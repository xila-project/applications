//! The images of installed native programs. The record in the bundle is their only owner.
//! See decision 0090.
use super::{BLOCK, ImageIndex, Images, SUITE, text};
use crate::{
    install::{self, Blocks, Part},
    transaction::{LAYOUT, VirtualStorage},
};
use alloc::{format, string::String, vec::Vec};
use xila::{
    code_store::{self, Digest},
    file_system::{Kind, Path, Permission},
    native_loader::{Error, Installation, StoredRecord, prefix_size},
    task::TaskIdentifier,
    virtual_file_system::VirtualFileSystem,
};
use xila_package_manager::installation::Storage;
use xila_package_manifest::{
    EXECUTABLES_DIRECTORY, IndexedManifest, ManifestFile, is_bundle_executable,
};

/// The generation and the stored digest that the record of a native program names.
type Record = (u32, Digest);

/// Whether the file of a native package is a program. `.wasm` marks WebAssembly.
pub(crate) fn is_program(path: &str) -> bool {
    is_bundle_executable(path) && !path.ends_with(".wasm")
}

/// Writes the programs of one native package to the store while the installer reads the
/// archive. A dropped installation leaves active images without a record. The next
/// reconciliation retires them.
pub(crate) struct Programs {
    images: Images,
    #[cfg_attr(not(feature = "prepare-webassembly-with-wamr"), expect(dead_code))]
    index: &'static dyn ImageIndex,
    /// The images of this package. No installed bundle has their records yet.
    installed: Vec<Record>,
    /// The flash for all programs of the package, in complete extents.
    needed: u64,
}

impl Programs {
    /// Refuse a package that the store cannot have, before the first write.
    pub(crate) fn new(
        vfs: &'static VirtualFileSystem,
        task: TaskIdentifier,
        index: Option<&'static dyn ImageIndex>,
        is_authenticated: bool,
        manifest: &IndexedManifest,
    ) -> Result<Self, String> {
        // A native program has all the rights of the firmware (Core #689).
        if !is_authenticated {
            return Err("a native package needs its developer key: use --public-key".into());
        }
        let store = index.and_then(|index| Some((index, index.store()?)));
        let (index, store) = store.ok_or("the code store for native programs did not open")?;
        let mut needed = 0u64;
        for file in manifest.files() {
            let file = file.map_err(|e| format!("invalid package manifest: {e:?}"))?;
            if is_program(&file.path) {
                let extent = file.size.checked_next_multiple_of(BLOCK as u64);
                needed = needed.saturating_add(extent.unwrap_or(u64::MAX));
            }
        }
        Ok(Self {
            images: Images {
                vfs,
                task,
                storage: VirtualStorage::new(vfs, task),
                store,
            },
            index,
            installed: Vec::new(),
            needed,
        })
    }

    /// Relocate the program that `blocks` reads next to its extent and activate it. The
    /// result is the file for the bundle.
    pub(crate) async fn install(
        &mut self,
        blocks: &mut Blocks<'_>,
        file: &ManifestFile,
    ) -> Result<[u8; StoredRecord::SIZE], String> {
        let size = u32::try_from(file.size).map_err(text)?;
        let original = file.digest().map_err(text)?;
        let original = Digest::decode(SUITE, &original).map_err(text)?;
        self.installed.try_reserve(1).map_err(|_| "no memory")?;

        // The prefix has the headers and the relocations. It stays until the verification.
        let mut prefix = Vec::new();
        let mut length = 0;
        let mut part;
        let end = loop {
            part = next(blocks).await?;
            let bytes = &blocks.block[..part.length];
            if prefix.is_empty() {
                length = prefix_size(bytes).map_err(|error| self.refused(error))?;
                prefix.try_reserve_exact(length).map_err(|_| "no memory")?;
            }
            let count = part.length.min(length - prefix.len());
            prefix.extend_from_slice(&bytes[..count]);
            if prefix.len() == length {
                break count;
            }
            if part.last {
                return Err(self.refused(Error::Truncated));
            }
        };

        let store = self.images.store;
        // This reservation changes no flash.
        if matches!(store.reserve(size), Err(code_store::Error::Full)) {
            self.make_space().await?;
        }
        let refused = |error| self.refused(error);
        let mut installation = Installation::begin(store, size, &mut prefix).map_err(refused)?;
        let mut start = end;
        loop {
            let bytes = &mut blocks.block[start..part.length];
            installation.write(bytes).map_err(refused)?;
            if part.last {
                break;
            }
            xila::task::yield_now().await;
            part = next(blocks).await?;
            start = 0;
        }
        let (verified, digest) = installation.verify(original).map_err(refused)?;
        let generation = verified.activate().map_err(text)?;
        self.installed.push((generation, digest));
        Ok(StoredRecord { generation, digest }.encode())
    }

    /// Retire each image that is not a native program in use. The modules run from their
    /// files until the next reconciliation prepares them again.
    async fn make_space(&mut self) -> Result<(), String> {
        #[cfg(feature = "prepare-webassembly-with-wamr")]
        self.index.clear();
        let records = self.images.records().await?;
        let is_used = |image: &Record| records.contains(image) || self.installed.contains(image);
        self.images.retire_others(is_used).await.map_err(text)
    }

    fn refused(&self, error: Error) -> String {
        match error {
            Error::Store(code_store::Error::Full) => format!(
                concat!(
                    text!(code_store_full),
                    ": the programs of this package need {} bytes"
                ),
                self.needed
            ),
            Error::WritableStorage => "the program has writable static data, which the code store \
                 cannot have. Use constants, the stack or the heap"
                .into(),
            Error::Store(error) => format!("the code store failed: {error:?}"),
            error => format!("the program cannot run from the code store: {error:?}"),
        }
    }
}

async fn next(blocks: &mut Blocks<'_>) -> Result<Part, String> {
    let part = blocks.next().await?;
    part.ok_or_else(|| "the package ends in a program".into())
}

impl Images {
    /// The records of the installed native programs. An error is a failed read or a
    /// failed allocation, and not a record with wrong contents.
    ///
    /// The execute permission shows a native program: the installer gives it to no other
    /// file, and the launch needs it. This does not depend on the manifest.
    pub(super) async fn records(&mut self) -> Result<Vec<Record>, String> {
        let mut records = Vec::new();
        for package in step(install::list(self.vfs, self.task).await)? {
            let directory = format!("{}/{EXECUTABLES_DIRECTORY}", LAYOUT.bundle(&package));
            // A bundle of the system image can have no programs.
            if !step(self.storage.exists(&directory).await)? {
                continue;
            }
            for name in step(self.storage.list(&directory).await)? {
                let path = format!("{directory}/{name}");
                let statistics = self
                    .vfs
                    .get_link_statistics_for_task(self.task, &Path::from_str(&path))
                    .await
                    .map_err(|error| format!("{path}: {error:?}"));
                let statistics = step(statistics)?;
                let mode = statistics.permissions.get_user();
                // Another size is an ELF file or a module, and not a failed read.
                if statistics.kind != Kind::File
                    || statistics.size != StoredRecord::SIZE as u64
                    || !mode.contains(Permission::Execute)
                {
                    continue;
                }
                let bytes = step(self.storage.read(&path, StoredRecord::SIZE).await)?;
                let bytes = bytes.ok_or_else(|| format!("{path} disappeared"))?;
                if !bytes.starts_with(&StoredRecord::MAGIC) {
                    continue;
                }
                let record = bytes.as_slice().try_into().map(StoredRecord::decode);
                if let Ok(Ok(record)) = record {
                    let space = records.try_reserve(1);
                    step(space.map_err(|_| "no memory for the records".into()))?;
                    records.push((record.generation, record.digest));
                } else {
                    xila::log::warning!("{package}: {name} is damaged. Install the package again");
                }
            }
            xila::task::yield_now().await;
        }
        Ok(records)
    }
}

/// The results in [`Images::records`] before the one that fails, for the tests.
#[cfg(test)]
pub static STEPS_TO_FAILURE: portable_atomic::AtomicUsize =
    portable_atomic::AtomicUsize::new(usize::MAX);

/// The result of a read or of an allocation, or a failure that a test injects.
fn step<T>(result: Result<T, String>) -> Result<T, String> {
    #[cfg(test)]
    if STEPS_TO_FAILURE.fetch_sub(1, portable_atomic::Ordering::Relaxed) == 0 {
        return Err("injected failure".into());
    }
    result
}
