//! WebAssembly modules in the code store, prepared for reading in place.
//! See decision 0077 and Applications #489.
use super::{ImageIndex, Images, text};
use crate::{install, repository, transaction::LAYOUT};
use alloc::{format, string::String, vec::Vec};
use wamr_rust_sdk::interpreter::Runtime;
use xila::{
    code_store::{Check, Digest, Error},
    file_system::{AccessFlags, Path},
    virtual_file_system::File,
};
use xila_package_manager::installation::Storage;
use xila_package_manifest::{ManifestFile, decode_sha256, is_bundle_executable, valid_identifier};
use xila_package_verification::Sha256Verifier;

const DIRECTORY: &str = "/configuration/system/packages/images";
const PENDING: &str = "/configuration/system/packages/images/.new";
/// The size of an extent is a multiple of this, and a write erases at most this.
const BLOCK: usize = 4096;

/// Suite 1 of the store: SHA-256.
const SUITE: u8 = 1;
/// The result of `Runtime::prepare_binary`: `CodeStoreEntry::FORMAT` of the runner.
const FORMAT: u8 = 1;
// The fields of a claim are in decision 0077. An image whose claim has another format has
// no live claim, and retires.
const DIGEST_END: usize = 33;
const HEADER: usize = 70;
const CLAIM_LIMIT: usize = HEADER + 96;

/// The image of an installed program, for the lookup of the runner, which checks it.
pub struct Image<'a> {
    pub package: &'a str,
    /// The path of the program in the bundle.
    pub path: &'a str,
    pub generation: u32,
    /// The digest of the program in the signed manifest.
    pub original: Digest,
    /// The digest of the prepared bytes in the store.
    pub stored: Digest,
}

/// What a package can put in the store. A program above a limit runs from its file.
#[derive(Clone, Copy)]
pub struct Limits {
    /// The source limit of the runner, which refuses a larger program. The
    /// preparation needs this much heap, and the heap to load the module.
    pub source_bytes: u32,
    /// Flash for one package, in complete extents.
    pub package_bytes: u32,
    /// Records for one package. A store has 32.
    pub package_images: u8,
}

impl Limits {
    pub const DEFAULT: Self = Self {
        source_bytes: 4 * 1024 * 1024,
        package_bytes: 256 * 1024,
        package_images: 4,
    };
}

/// The generation, the stored digest and the bytes of a claim in use.
type Claim = (u32, Digest, Vec<u8>);

pub(super) struct Claims {
    /// The files, also of claims that are not in use.
    names: Vec<String>,
    live: Vec<Claim>,
}

impl Claims {
    pub(super) fn contains(&self, image: &(u32, Digest)) -> bool {
        self.live.iter().any(|claim| (claim.0, claim.1) == *image)
    }
}

impl Images {
    pub(super) async fn claims(&mut self) -> Option<Claims> {
        repository::ensure_directory(self.vfs, self.task, DIRECTORY)
            .await
            .ok()?;
        let names = self.storage.list(DIRECTORY).await.ok()?;
        let live = self.live_claims(&names).await;
        if live.is_none() {
            xila::log::warning!("No memory for the claims of the code store");
        }
        Some(Claims { names, live: live? })
    }

    /// Delete the claims without an image when the unused images are `retired`. Then
    /// select the images of each installed package and prepare the missing ones. An
    /// installed file always stays usable.
    pub(super) async fn prepare(
        &mut self,
        index: &dyn ImageIndex,
        claims: &Claims,
        retired: bool,
    ) -> Option<()> {
        if retired {
            for name in &claims.names {
                if !claims.live.iter().any(|claim| name.parse() == Ok(claim.0)) {
                    let _ = self.storage.remove(&format!("{DIRECTORY}/{name}")).await;
                }
            }
        }
        for package in install::list(self.vfs, self.task).await.ok()? {
            let _ = self.fill(index, &package, &claims.live).await;
        }
        Some(())
    }

    /// The first claim of each installed program whose image is not wrong. `None` is a
    /// failed allocation.
    async fn live_claims(&mut self, names: &[String]) -> Option<Vec<Claim>> {
        let mut live: Vec<Claim> = Vec::new();
        live.try_reserve_exact(names.len()).ok()?;
        for name in names {
            if let Some(claim) = self.current_claim(name).await
                && live
                    .iter()
                    .all(|other| other.2[DIGEST_END..] != claim.2[DIGEST_END..])
            {
                match self.store.acquire(claim.0, claim.1, Check::FirstUse) {
                    Err(Error::Missing | Error::Digest) => {}
                    // Another error can pass. The runner checks the image again.
                    _ => live.push(claim),
                }
            }
            xila::task::yield_now().await;
        }
        Some(live)
    }

    /// The claim `name`, if the installed package still has its archive.
    async fn current_claim(&mut self, name: &str) -> Option<Claim> {
        let generation = name.parse().ok()?;
        let path = format!("{DIRECTORY}/{name}");
        let bytes = self.storage.read(&path, CLAIM_LIMIT).await.ok()??;
        let stored = Digest::decode(*bytes.first()?, bytes.get(1..DIGEST_END)?).ok()?;
        let package = core::str::from_utf8(bytes.get(HEADER..)?).ok()?;
        if bytes[DIGEST_END] != FORMAT || !valid_identifier(package) {
            return None;
        }
        let (archive, _) = self.archive(package).await.ok()?;
        if archive? != bytes[HEADER - 32..HEADER] {
            return None;
        }
        Some((generation, stored, bytes))
    }

    /// The digest of the installed archive if a key authenticated it, and its version.
    async fn archive(&mut self, package: &str) -> Result<(Option<[u8; 32]>, String), String> {
        let origin = repository::origin(self.vfs, self.task, package).await?;
        Ok(match origin {
            Some(origin) if origin.package_key.is_some() => {
                (decode_sha256(&origin.archive_sha256).ok(), origin.version)
            }
            _ => (None, String::new()),
        })
    }

    /// Select the images of an installed package and prepare the missing ones.
    async fn fill(&mut self, index: &dyn ImageIndex, package: &str, live: &[Claim]) -> Option<()> {
        let (archive, version) = self.archive(package).await.ok()?;
        let archive = archive?;
        let manifest = install::installed_manifest(self.vfs, self.task, package)
            .await
            .ok()??;
        if manifest.name() != package
            || manifest.version() != version
            || manifest.target() != install::WASM_TARGET
        {
            return None;
        }
        let mut limits = index.limits();
        for (number, file) in (0..).zip(manifest.files()) {
            let file = file.ok()?;
            if !file.path.ends_with(".wasm") || !is_bundle_executable(&file.path) {
                continue;
            }
            // The order of the manifest: each reconciliation selects the same programs.
            let extent = || file.size.next_multiple_of(BLOCK as u64);
            if file.size > limits.source_bytes.into()
                || extent() > limits.package_bytes.into()
                || limits.package_images == 0
            {
                continue;
            }
            limits.package_bytes -= extent() as u32;
            limits.package_images -= 1;
            let original = file.digest().ok()?;
            let number: [u8; 4] = u32::to_le_bytes(number);
            let owner = [&[FORMAT], &number[..], &archive, package.as_bytes()].concat();
            let mut claims = live.iter();
            let image = match claims.find(|(_, _, claim)| claim[DIGEST_END..] == owner) {
                Some((generation, stored, _)) => Ok((*generation, *stored)),
                None => self.prepare_module(package, &file, &original, &owner).await,
            };
            match image {
                Ok((generation, stored)) => index.select(Image {
                    package,
                    path: &file.path,
                    generation,
                    original: Digest::decode(SUITE, &original).ok()?,
                    stored,
                }),
                Err(error) => xila::log::warning!(
                    "{package}: {} is not in the code store: {error}",
                    file.path
                ),
            }
            xila::task::yield_now().await;
        }
        Some(())
    }

    /// Prepare a copy of a program, write it to the store, claim it and activate it.
    async fn prepare_module(
        &mut self,
        package: &str,
        file: &ManifestFile,
        original: &[u8; 32],
        owner: &[u8],
    ) -> Result<(u32, Digest), String> {
        // A full store must not cost the preparation. This changes no flash.
        let mut writer = self.store.reserve(file.size as u32).map_err(text)?;
        let source = format!("{}/{}", LAYOUT.bundle(package), file.path);
        let mut module = Vec::new();
        module
            .try_reserve_exact(file.size as usize)
            .map_err(|_| "no memory")?;
        module.resize(file.size as usize, 0);
        let path = Path::from_str(&source);
        let mut source = File::open(self.vfs, self.task, path, AccessFlags::Read.into())
            .await
            .map_err(text)?;
        let mut end = 0;
        while let Ok(count @ 1..) = source.read(&mut module[end..]).await {
            end += count;
        }
        source.close(self.vfs).await.map_err(text)?;
        if hash(&module) != Some(*original) {
            return Err("another digest".into());
        }
        Runtime::<()>::new(&[])
            .and_then(|runtime| runtime.prepare_binary(&mut module))
            .map_err(|_| "refused by the interpreter")?;
        for block in module.chunks(BLOCK) {
            writer.write(block).map_err(text)?;
            xila::task::yield_now().await;
        }
        let digest = hash(&module).ok_or("no digest")?;
        drop(module);
        let stored = Digest::decode(SUITE, &digest).map_err(text)?;
        let verified = writer.verify(stored).map_err(text)?;
        let generation = verified.generation();
        let path = format!("{DIRECTORY}/{generation}");
        // The deletion of an old claim failed.
        if self.storage.exists(&path).await? {
            return Err("an old claim has its number".into());
        }
        let claim = [&[SUITE], &digest[..], owner].concat();
        // The claim comes first, so that a cut does not cost another preparation.
        self.storage.write(PENDING, &claim).await?;
        self.storage.rename(PENDING, &path).await?;
        verified.activate().map_err(text)?;
        Ok((generation, stored))
    }
}

pub(crate) fn hash(bytes: &[u8]) -> Option<[u8; 32]> {
    let mut hash = Sha256Verifier::new();
    hash.update(bytes).ok()?;
    hash.finalize().ok()
}
