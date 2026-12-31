//! Quarantined, bounded-memory Xila package installation.
//!
//! A .xpk is only trusted after EOF and the TAR terminator have been checked,
//! every payload hash has matched, and (unless explicitly overridden) its
//! manifest signature has been verified with a key the device trusts
//! through a repository: the root authenticates the repository key. The
//! signed entry supplies the package key for manifest verification. A local
//! archive can instead give its developer key, which the origin then pins.
//!
//! The installer hashes the archive blocks that it extracts. A registry entry
//! must pin that digest and size.
//!
//! The verified bundle is then activated by package_manager's
//! crash-consistent installation transactions (see `transaction`).
//!
//! We never check signatures again at application launch: the installed files
//! are owned and protected by the Xila filesystem / permission model.

use alloc::{
    boxed::Box,
    format,
    string::{String, ToString},
    vec::Vec,
};
use portable_atomic::{AtomicUsize, Ordering};
use tar_no_std::{BLOCKSIZE, StreamEvent, TarStreamParser};
use xila::{
    file_system::{AccessFlags, CreateFlags, Flags, Kind, Path, Permissions},
    task::TaskIdentifier,
    virtual_file_system::{Directory, File, VirtualFileSystem},
};
use xila_package_manager::installation::{self, Activated, Mode, Outcome, Recovery};
use xila_package_manager::trust::{self, SignedRotation};
use xila_package_manifest::{
    Archive, DOWNLOAD_PREFIX, EXECUTABLES_DIRECTORY, IndexedManifest, MANIFEST_PATH,
    MAX_MANIFEST_BYTES, MAX_ROTATION_BYTES, ORIGIN_FORMAT_VERSION, ORIGIN_SCHEMA_URL, Origin,
    PackageKey, RegistryEntry, SIGNATURE_SUFFIX, STAGING_PREFIX, XilaVersion, decode_sha256,
    encode_sha256, is_webassembly, target_compatible, validate_path,
};
use xila_package_reader::StreamingVerifier;
use xila_package_verification::{
    MAX_PUBLIC_KEY_BYTES, MAX_SIGNATURE_BYTES, Sha256Verifier, SuitePublicKey,
};

#[cfg(feature = "stored-native-programs")]
use crate::code_store::Programs;
#[cfg(feature = "package-services")]
use crate::services;
use crate::{
    repository,
    transaction::{LAYOUT, Session},
};

/// Same as `Path::APPLICATION_BUNDLES`; a `&str` because `Path::as_str` is not `const`.
pub const INSTALLED_ROOT: &str = "/applications/bundles";
static NEXT_STAGING: AtomicUsize = AtomicUsize::new(1);

// The fixed parts of the messages, for a program that must recognize a problem.
pub(crate) const CREATE_DIRECTORY: &str = "cannot create directory";
pub(crate) const CREATE_FILE: &str = "cannot create package file";
pub(crate) const CREATE_STAGING: &str = "cannot create package staging directory";
pub(crate) const WRITE_FAILED: &str = "package write failed";
pub(crate) const WRITE_STALLED: &str = "package write stalled";
pub(crate) const NOT_WASI: &str =
    concat!(text!(not_supported), "is not a WASI Preview 1 application");
#[cfg(not(feature = "package-services"))]
pub(crate) const HAS_SERVICES: &str = concat!(
    text!(not_supported),
    "has services, which this firmware cannot install"
);
pub(crate) const PACKAGE_MISMATCH: &str = "package rejected: it differs from its registry entry";
pub(crate) const ARCHIVE_MISMATCH: &str =
    "archive rejected: its size or SHA-256 differs from its registry entry";
/// The archive ends too early, or it has no valid structure.
pub(crate) const DAMAGED: &str = "package rejected: the archive is damaged or not complete";
pub(crate) const NO_MANIFEST: &str = "package rejected: it does not start with its manifest";

fn error(context: &str, detail: impl core::fmt::Display) -> String {
    format!("{context}: {detail}")
}

async fn ensure_directory(
    vfs: &VirtualFileSystem,
    task: TaskIdentifier,
    path: &str,
) -> Result<(), String> {
    match Directory::create(vfs, task, Path::from_str(path)).await {
        Ok(()) => Ok(()),
        Err(xila::io_error::Kind::AlreadyExists) => {
            let stat = vfs
                .get_link_statistics_for_task(task, &Path::from_str(path))
                .await
                .map_err(|e| error("cannot inspect directory", e))?;
            if stat.kind == Kind::Directory {
                Ok(())
            } else {
                Err(format!("not a directory: {path}"))
            }
        }
        Err(e) => Err(error(CREATE_DIRECTORY, e)),
    }
}

/// Reject non-regular files and disallow traversing a TAR-controlled path.
/// The package reader additionally checks strict archive order and hashes.
async fn open_target(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    staging: &str,
    entry: &str,
) -> Result<File<'static>, String> {
    if entry != MANIFEST_PATH {
        validate_path(entry).map_err(|_| "unsafe package file path".to_string())?;
    }
    let mut parent = staging.to_string();
    let mut fragments = entry.split('/').peekable();
    while let Some(part) = fragments.next() {
        if fragments.peek().is_none() {
            break;
        }
        parent.push('/');
        parent.push_str(part);
        ensure_directory(vfs, task, &parent).await?;
    }
    let path = format!("{staging}/{entry}");
    File::open(
        vfs,
        task,
        Path::from_str(&path),
        Flags::new(
            AccessFlags::Write,
            Some(CreateFlags::CREATE_EXCLUSIVE),
            None,
        ),
    )
    .await
    .map_err(|e| error(CREATE_FILE, e))
}

async fn write_all(file: &mut File<'_>, bytes: &[u8]) -> Result<(), String> {
    let mut offset = 0;
    while offset < bytes.len() {
        let count = file
            .write(&bytes[offset..])
            .await
            .map_err(|e| error(WRITE_FAILED, e))?;
        if count == 0 {
            return Err(WRITE_STALLED.into());
        }
        offset += count;
    }
    Ok(())
}

/// Read an entire 512-byte TAR block while handling short VFS reads.
/// Partial blocks are always rejected, never treated as a clean EOF.
async fn next_block(file: &mut File<'_>, output: &mut [u8; BLOCKSIZE]) -> Result<bool, String> {
    let mut received = 0;
    while received < output.len() {
        let n = file
            .read(&mut output[received..])
            .await
            .map_err(|e| error("package read failed", e))?;
        if n == 0 {
            return if received == 0 {
                Ok(false)
            } else {
                Err(DAMAGED.into())
            };
        }
        received += n;
    }
    Ok(true)
}

/// Why the library refuses the contents of an archive.
pub(crate) fn refused(problem: impl core::fmt::Debug) -> String {
    format!(concat!(text!(archive_rejected), "{:?}"), problem)
}

async fn close_output(
    vfs: &VirtualFileSystem,
    output: &mut Option<File<'static>>,
) -> Result<(), String> {
    if let Some(mut file) = output.take() {
        let flush = file
            .flush()
            .await
            .map_err(|e| error("file flush failed", e));
        let close = file
            .close(vfs)
            .await
            .map_err(|e| error("file close failed", e));
        flush.and(close)?;
    }
    Ok(())
}

/// Read a file of at most `limit` bytes that must exist.
async fn read_bounded(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    path: &str,
    limit: usize,
) -> Result<Vec<u8>, String> {
    repository::read_file(vfs, task, path, limit)
        .await?
        .ok_or_else(|| error("cannot open", format_args!("{path}: not found")))
}

async fn read_public_key(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    path: &str,
) -> Result<SuitePublicKey, String> {
    let raw = read_bounded(vfs, task, path, MAX_PUBLIC_KEY_BYTES).await?;
    SuitePublicKey::from_bytes(&raw)
        .and_then(|key| key.validate().map(|()| key))
        .map_err(|problem| format!("invalid public key: {problem}"))
}

pub(crate) const fn running_xila_version() -> XilaVersion {
    XilaVersion::new(xila_version::RUNNING.major, xila_version::RUNNING.minor)
}

/// The target of WebAssembly packages. The Wasm runtime runs them on every device.
pub(crate) const WASM_TARGET: &str = "wasm32-wasip1";

/// The targets that do not depend on the processor, for a message.
#[cfg(not(feature = "python-packages"))]
pub(crate) const PORTABLE_TARGETS: &str = WASM_TARGET;
#[cfg(feature = "python-packages")]
pub(crate) const PORTABLE_TARGETS: &str = "wasm32-wasip1, micropython";

/// The Rust target triple of this build. A native package runs here when its
/// target is compatible with it (`xila_package_manifest::target_compatible`).
pub(crate) const RUNNING_TARGET: &str = env!("XILA_PACKAGE_RUNNING_TARGET");

/// What the programs of a package are.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum ProgramKind {
    WebAssembly,
    Native,
    /// Without the feature, `micropython` is one more native target that this device is not.
    #[cfg(feature = "python-packages")]
    Python,
}

impl ProgramKind {
    pub(crate) fn of(target: &str) -> Self {
        #[cfg(feature = "python-packages")]
        if target == xila_package_manifest::PYTHON_TARGET {
            return Self::Python;
        }
        if is_webassembly(target) {
            Self::WebAssembly
        } else {
            Self::Native
        }
    }

    /// Whether `path` is a program of this kind. A native executable has no extension
    /// convention.
    pub(crate) fn matches(self, path: &str) -> bool {
        xila_package_manifest::is_bundle_executable(path)
            && match self {
                Self::WebAssembly => path.ends_with(".wasm"),
                Self::Native => !path.ends_with(".wasm"),
                #[cfg(feature = "python-packages")]
                Self::Python => path.ends_with(".py"),
            }
    }
}

/// Check a manifest against this device. It reads the inventory one entry at
/// a time and never builds the whole list, which keeps the peak heap near the
/// size of the manifest bytes.
///
/// `device` is the target that native packages run on.
fn check_compatibility(manifest: &IndexedManifest, device: &str) -> Result<(), String> {
    let kind = ProgramKind::of(manifest.target());
    if kind == ProgramKind::WebAssembly {
        if manifest.target() != WASM_TARGET {
            return Err(NOT_WASI.into());
        }
    } else if kind == ProgramKind::Native && !target_compatible(manifest.target(), device) {
        return Err(format!(
            concat!(text!(targets), "{}, this device runs {} and {}"),
            manifest.target(),
            PORTABLE_TARGETS,
            device
        ));
    }
    let running = running_xila_version();
    if !xila_package_manifest::compatible(manifest.xila_version(), running) {
        return Err(format!(
            concat!(text!(requires), "{}, running Xila {}"),
            manifest.xila_version(),
            running
        ));
    }
    let mut has_program = false;
    for file in manifest.files() {
        let file = file.map_err(refused)?;
        #[cfg(feature = "python-packages")]
        if kind == ProgramKind::Python && file.path.starts_with("services/") {
            return Err(concat!(
                text!(not_supported),
                "is a Python package with a service, but a device runs one Python script at a time"
            )
            .into());
        }
        // Without its services, the package installs but does not work.
        #[cfg(not(feature = "package-services"))]
        if file.path.starts_with("services/") && file.path.ends_with(".json") {
            return Err(HAS_SERVICES.into());
        }
        has_program |= kind.matches(&file.path);
    }
    // Until capability consent and sandbox policy are implemented, do not
    // silently grant declared capabilities to newly installed code.
    // `services::check` accepts the network capabilities of approved services.
    #[cfg(feature = "package-services")]
    let refused = manifest
        .capabilities()
        .iter()
        .any(|capability| services::network_right(capability).is_none());
    #[cfg(not(feature = "package-services"))]
    let refused = !manifest.capabilities().is_empty();
    if refused {
        return Err(CAPABILITIES_REFUSED.into());
    }
    if has_program {
        return Ok(());
    }
    Err(match kind {
        ProgramKind::WebAssembly => "package contains no bundled WASI executable",
        ProgramKind::Native => "package contains no bundled native executable",
        #[cfg(feature = "python-packages")]
        ProgramKind::Python => "package contains no bundled Python program",
    }
    .into())
}

/// What an archive must satisfy, and where its native programs go.
struct Checks<'a> {
    /// The key that must have signed the package. `None` authenticates nothing.
    key: Option<&'a SuitePublicKey>,
    /// The digest and the size of the archive.
    archive: Option<&'a Archive>,
    #[cfg(feature = "stored-native-programs")]
    index: Option<&'static dyn crate::code_store::ImageIndex>,
}

/// The blocks of an archive. Each one goes through the archive digest and the verifier.
pub(crate) struct Blocks<'a> {
    source: &'a mut File<'static>,
    verifier: StreamingVerifier<'a>,
    hasher: Sha256Verifier,
    length: u64,
    expected: Option<&'a Archive>,
    pub(crate) block: [u8; BLOCKSIZE],
}

/// The contents of a declared file at the start of the present block.
pub(crate) struct Part {
    /// The file starts in the next block.
    pub(crate) first: bool,
    /// The file is complete and has the digest of the manifest.
    pub(crate) last: bool,
    pub(crate) length: usize,
}

impl Blocks<'_> {
    /// Read up to the next part of a declared file, or up to the end of the archive.
    pub(crate) async fn next(&mut self) -> Result<Option<Part>, String> {
        while next_block(self.source, &mut self.block).await? {
            self.length += BLOCKSIZE as u64;
            if self
                .expected
                .is_some_and(|expected| self.length > expected.size)
            {
                return Err(ARCHIVE_MISMATCH.into());
            }
            self.hasher
                .update(&self.block)
                .map_err(|_| DAMAGED.to_string())?;
            // The verifier returns the bytes of a declared file only after
            // it verified the signature of the manifest.
            let chunk = self.verifier.extract(&self.block).map_err(refused)?;
            if let Some(chunk) = chunk {
                return Ok(Some(Part {
                    first: chunk.first,
                    last: chunk.last,
                    length: chunk.bytes.len(),
                }));
            }
        }
        Ok(None)
    }
}

/// Extract `archive` into `staging` and return its manifest. `digest` receives
/// the SHA-256 of the blocks that were read. With `checks.archive`, those
/// blocks must have its digest and size. The caller owns `digest`, so that the
/// nested futures do not each hold a copy of it.
async fn extract(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    archive: &str,
    staging: &str,
    checks: Checks<'_>,
    digest: &mut [u8; 32],
) -> Result<IndexedManifest, String> {
    let mut source = File::open(vfs, task, Path::from_str(archive), AccessFlags::Read.into())
        .await
        .map_err(|e| error("cannot open package archive", e))?;

    let operation = async {
        let mut blocks = Blocks {
            source: &mut source,
            verifier: StreamingVerifier::new(checks.key),
            hasher: Sha256Verifier::new(),
            length: 0,
            expected: checks.archive,
            block: [0; BLOCKSIZE],
        };
        let mut active: Option<File<'static>> = None;
        let mut checked = false;
        #[cfg(feature = "stored-native-programs")]
        let (mut starts, mut programs) = (false, None);

        let result = async {
            while let Some(part) = blocks.next().await? {
                if !checked {
                    // Refuse an incompatible package before any of its bytes
                    // reach the staging directory.
                    let manifest = blocks
                        .verifier
                        .manifest()
                        .ok_or_else(|| DAMAGED.to_string())?;
                    check_compatibility(manifest, RUNNING_TARGET)?;
                    #[cfg(feature = "stored-native-programs")]
                    if ProgramKind::of(manifest.target()) != ProgramKind::WebAssembly {
                        // Its programs have all the rights of the firmware (Core #689).
                        if checks.key.is_none() {
                            return Err("only a WebAssembly package can omit its developer key: \
                                 use --public-key"
                                .into());
                        }
                        // The interpreter reads a Python program from its file.
                        if ProgramKind::of(manifest.target()) == ProgramKind::Native {
                            programs = Some(Programs::new(vfs, task, checks.index, manifest)?);
                        }
                    }
                    let output =
                        active.insert(open_target(vfs, task, staging, MANIFEST_PATH).await?);
                    write_all(output, manifest.bytes()).await?;
                    close_output(vfs, &mut active).await?;
                    checked = true;
                }
                // Only the installer writes the record of a stored program. A record of
                // a package could name or protect the image of another one.
                #[cfg(feature = "stored-native-programs")]
                if core::mem::replace(&mut starts, part.first)
                    && blocks.block[..part.length]
                        .starts_with(&xila::native_loader::StoredRecord::MAGIC)
                {
                    return Err("package rejected: it contains a record of the code store".into());
                }
                if part.first {
                    let file = blocks
                        .verifier
                        .declared_file()
                        .ok_or_else(|| DAMAGED.to_string())?;
                    #[cfg(feature = "stored-native-programs")]
                    if let Some(programs) = &mut programs
                        && ProgramKind::Native.matches(&file.path)
                    {
                        let file = file.clone();
                        let record = programs
                            .install(&mut blocks, &file)
                            .await
                            .map_err(|problem| format!("{problem}\n{}", file.path))?;
                        let output =
                            active.insert(open_target(vfs, task, staging, &file.path).await?);
                        write_all(output, &record).await?;
                        close_output(vfs, &mut active).await?;
                        starts = false;
                        continue;
                    }
                    active = Some(open_target(vfs, task, staging, &file.path).await?);
                }
                let output = active.as_mut().ok_or_else(|| DAMAGED.to_string())?;
                write_all(output, &blocks.block[..part.length]).await?;
                if part.last {
                    close_output(vfs, &mut active).await?;
                }
            }
            let manifest = blocks.verifier.finish().map_err(refused)?;
            if !checked {
                // A package without files has no executable.
                check_compatibility(&manifest, RUNNING_TARGET)?;
            }
            // The archive digest covers every block, including TAR end padding.
            *digest = blocks
                .hasher
                .finalize()
                .map_err(|_| "hashing failed".to_string())?;
            if checks.archive.is_some_and(|expected| {
                blocks.length != expected.size
                    || decode_sha256(&expected.sha256).ok() != Some(*digest)
            }) {
                return Err(ARCHIVE_MISMATCH.into());
            }
            Ok(manifest)
        }
        .await;
        // Never abandon an open VFS handle on validation failure.
        let closed = close_output(vfs, &mut active).await;
        match (result, closed) {
            (Err(e), _) => Err(e),
            (Ok(_), Err(e)) => Err(e),
            (Ok(manifest), Ok(())) => Ok(manifest),
        }
    }
    .await;
    let close = source
        .close(vfs)
        .await
        .map_err(|e| error("archive close failed", e));
    match (operation, close) {
        (Err(e), _) => Err(e),
        (Ok(_), Err(e)) => Err(e),
        (Ok(manifest), Ok(())) => Ok(manifest),
    }
}

/// Remove failed / interrupted staging trees without touching live installs.
/// Directory listing is completed and closed before any child is removed.
pub(crate) async fn remove_tree(
    vfs: &VirtualFileSystem,
    task: TaskIdentifier,
    root: &str,
) -> Result<(), String> {
    let mut pending: Vec<(String, bool)> = alloc::vec![(root.to_string(), false)];
    while let Some((path, remove)) = pending.pop() {
        if remove {
            vfs.remove(task, Path::from_str(&path))
                .await
                .map_err(|e| error("cannot clean staging entry", e))?;
            continue;
        }
        let mut directory = match Directory::open(vfs, task, Path::from_str(&path)).await {
            Ok(directory) => directory,
            // An older Core left this directory after a power cut, so it is empty.
            Err(xila::io_error::Kind::MissingAttribute) => {
                pending.push((path, true));
                continue;
            }
            Err(e) => return Err(error("cannot open staging directory", e)),
        };
        let mut children = Vec::new();
        let scan = async {
            while let Some(entry) = directory
                .read()
                .await
                .map_err(|e| error("cannot read staging directory", e))?
            {
                if matches!(entry.name.as_str(), "." | "..") {
                    continue;
                }
                children.push((
                    format!("{path}/{}", entry.name),
                    entry.kind == Kind::Directory,
                ));
            }
            Ok::<_, String>(())
        }
        .await;
        let close = directory
            .close(vfs)
            .await
            .map_err(|e| error("cannot close staging directory", e));
        scan.and(close)?;
        pending.push((path, true));
        for (child, directory) in children {
            pending.push((child, !directory));
        }
    }
    Ok(())
}

/// Make the staged tree read-only. With `native`, the files of the
/// `executables` directory also get the execute permission, which the launcher
/// requires for a native program, and the runner for a Python program. A
/// WebAssembly module is data for the runtime, so it stays non-executable.
async fn seal_tree(
    vfs: &VirtualFileSystem,
    task: TaskIdentifier,
    root: &str,
    native: bool,
) -> Result<(), String> {
    let mut pending = alloc::vec![root.to_string()];
    let readonly_file =
        Permissions::from_octal(0o444).ok_or_else(|| "invalid file mode".to_string())?;
    let program =
        Permissions::from_octal(0o555).ok_or_else(|| "invalid program mode".to_string())?;
    let readonly_directory =
        Permissions::from_octal(0o555).ok_or_else(|| "invalid directory mode".to_string())?;
    while let Some(path) = pending.pop() {
        let stat = vfs
            .get_link_statistics_for_task(task, &Path::from_str(&path))
            .await
            .map_err(|e| error("cannot inspect staged path", e))?;
        if stat.kind == Kind::Directory {
            let mut directory = Directory::open(vfs, task, Path::from_str(&path))
                .await
                .map_err(|e| error("cannot open staged directory", e))?;
            let mut children = Vec::new();
            let scan = async {
                while let Some(entry) = directory
                    .read()
                    .await
                    .map_err(|e| error("cannot read staged directory", e))?
                {
                    if !matches!(entry.name.as_str(), "." | "..") {
                        children.push(format!("{path}/{}", entry.name));
                    }
                }
                Ok::<_, String>(())
            }
            .await;
            let close = directory
                .close(vfs)
                .await
                .map_err(|e| error("close failed", e));
            scan.and(close)?;
            pending.extend(children);
            vfs.set_permissions(task, Path::from_str(&path), readonly_directory)
                .await
                .map_err(|e| error("cannot seal package directory", e))?;
        } else if stat.kind == Kind::File {
            let mode = if native
                && path
                    .strip_prefix(root)
                    .and_then(|rest| rest.strip_prefix('/'))
                    .and_then(|rest| rest.strip_prefix(EXECUTABLES_DIRECTORY))
                    .and_then(|rest| rest.strip_prefix('/'))
                    .is_some_and(|name| !name.contains('/'))
            {
                program
            } else {
                readonly_file
            };
            vfs.set_permissions(task, Path::from_str(&path), mode)
                .await
                .map_err(|e| error("cannot seal package file", e))?;
        } else {
            return Err("special file found in staged package".into());
        }
    }
    Ok(())
}

/// A new private staging directory: its name in the bundles directory and its path.
async fn new_staging(
    vfs: &VirtualFileSystem,
    task: TaskIdentifier,
) -> Result<(String, String), String> {
    for _ in 0..64 {
        let id = NEXT_STAGING.fetch_add(1, Ordering::Relaxed);
        let name = format!("{STAGING_PREFIX}{id:x}");
        let path = format!("{INSTALLED_ROOT}/{name}");
        match Directory::create(vfs, task, Path::from_str(&path)).await {
            Ok(()) => {
                // No unverified executable bytes may be visible to another
                // user. The directory initially contains no files; restrict
                // it before opening the untrusted archive or writing payloads.
                let private = Permissions::from_octal(0o700)
                    .ok_or_else(|| "invalid quarantine permissions".to_string())?;
                if let Err(problem) = vfs
                    .set_permissions(task, Path::from_str(&path), private)
                    .await
                {
                    let _ = vfs.remove(task, Path::from_str(&path)).await;
                    return Err(error("cannot protect staging directory", problem));
                }
                return Ok((name, path));
            }
            Err(xila::io_error::Kind::AlreadyExists) => continue,
            Err(e) => return Err(error(CREATE_STAGING, e)),
        }
    }
    Err("could not allocate a staging directory".into())
}

/// A fresh path for a downloaded archive, hidden from `list` like staging.
pub fn new_download_path() -> String {
    let id = NEXT_STAGING.fetch_add(1, Ordering::Relaxed);
    format!("{INSTALLED_ROOT}/{DOWNLOAD_PREFIX}{id:x}.xpk")
}

/// A package installed or upgraded by [`install_verified`].
pub struct Installed {
    pub name: String,
    pub version: String,
    pub activated: Activated,
}

/// Whether a recovery completed the installation or upgrade of `name`.
pub(crate) fn completed(recovery: &Recovery, name: &str) -> bool {
    matches!(&recovery.transaction, Some((transaction, Outcome::Completed)) if transaction.name == name)
}

/// The pin of the developer key `key`. Its generation counts `rotations` from
/// the installed pin, and `installation::activate` verifies that chain. Without
/// an installed pin, the key is generation 1.
async fn developer_key(
    session: &mut Session,
    name: &str,
    key: &SuitePublicKey,
    rotations: usize,
) -> Result<PackageKey, String> {
    let installed = installation::origin(&mut session.storage, &LAYOUT, name)
        .await
        .map_err(|e| repository::invalid_origin(name, e))?;
    let generation = installed
        .and_then(|origin| origin.package_key)
        .map_or(1, |pin| pin.generation.saturating_add(rotations as u32));
    PackageKey::new(generation, key).map_err(|e| format!("unsupported developer key: {e:?}"))
}

pub(crate) const CAPABILITIES_REFUSED: &str = concat!(
    text!(not_supported),
    "requests capabilities; installation policy is not implemented"
);

/// Where an archive comes from, and what authenticates it.
pub enum Source<'a> {
    /// A local archive outside the repositories, with the developer key that
    /// must have signed it, or `None` to not authenticate its publisher. The
    /// origin pins that key, so an upgrade needs it or a rotation from it.
    Local(Option<&'a SuitePublicKey>),
    /// The signed entry of `repository`. It pins the archive bytes, the
    /// manifest and the package key.
    ///
    /// The installer does not authenticate the entry again, and the type does
    /// not prove it. Pass only an entry that `trust::check_listed` and
    /// `TrustedRoot::verify_entry` accepted, as `repository::find` does.
    Registry {
        repository: &'a str,
        entry: &'a RegistryEntry,
    },
}

/// Verify `archive` into a staging directory, then activate it. With
/// [`Source::Registry`], the extracted bytes and the manifest must match the
/// entry before anything is published.
pub async fn install_verified(
    session: &mut Session,
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    archive: &str,
    source: Source<'_>,
    mode: Mode,
    rotations: &[SignedRotation<'_>],
) -> Result<Installed, String> {
    let entry_key;
    let (key, entry, repository) = match source {
        Source::Local(key) => (key, None, None),
        Source::Registry { repository, entry } => {
            entry_key = trust::package_key(entry)
                .map_err(|problem| repository::rejected(repository, &entry.name, problem))?;
            (Some(&entry_key), Some(entry), Some(repository))
        }
    };
    let (staging_name, staging) = new_staging(vfs, task).await?;
    let mut digest = [0; 32];
    #[cfg(feature = "package-services")]
    let mut services = Vec::new();
    let verified = async {
        let checks = Checks {
            key,
            archive: entry.map(|entry| &entry.archive),
            #[cfg(feature = "stored-native-programs")]
            index: session.index,
        };
        let manifest = extract(vfs, task, archive, &staging, checks, &mut digest).await?;
        if let Some(entry) = entry {
            entry
                .check_indexed_manifest(&manifest)
                .map_err(|_| PACKAGE_MISMATCH.to_string())?;
        }
        #[cfg(feature = "package-rollback")]
        session.check_archive(&encode_sha256(&digest))?;
        let native = !is_webassembly(manifest.target());
        let name = manifest.name().to_string();
        let version = manifest.version().to_string();
        // Only the named package can lose its pin, whatever the archive holds
        // when it is read.
        #[cfg(feature = "discard-developer-key")]
        if mode == Mode::UpgradeDiscardingKey
            && session.discarded_key_package.as_ref() != Some(&name)
        {
            return Err(format!(
                "--discard-developer-key names another package: the archive holds {name}"
            ));
        }
        #[cfg(feature = "package-services")]
        {
            services = services::check(
                session,
                &staging,
                &manifest,
                key.is_some() && mode == Mode::Upgrade,
            )
            .await?;
        }
        drop(manifest);
        seal_tree(vfs, task, &staging, native).await?;
        let package_key = match (entry, key) {
            (Some(entry), _) => Some(entry.package_key.clone()),
            (None, Some(key)) => Some(developer_key(session, &name, key, rotations.len()).await?),
            (None, None) => None,
        };
        // Last: `services::complete` restores the services after a failure.
        #[cfg(feature = "package-services")]
        services::prepare(
            &mut session.storage,
            &name,
            &encode_sha256(&digest),
            &services,
        )
        .await?;
        Ok::<_, String>((name, version, package_key))
    }
    .await;
    let (name, version, package_key) = match verified {
        Ok(identity) => identity,
        Err(problem) => {
            return match remove_tree(vfs, task, &staging).await {
                Ok(()) => Err(problem),
                Err(cleanup) => Err(format!("{problem}; cleanup also failed: {cleanup}")),
            };
        }
    };
    #[cfg(feature = "package-services")]
    let package = name.clone();
    let origin = Origin {
        schema: Some(ORIGIN_SCHEMA_URL.into()),
        format_version: ORIGIN_FORMAT_VERSION,
        repository: repository.map(Into::into),
        name: name.clone(),
        version: version.clone(),
        // Format the digest here, so that no string is allocated during the
        // earlier steps, which need more memory.
        archive_sha256: encode_sha256(&digest),
        package_key,
        previous_version: None,
        previous_archive_sha256: None,
    };
    #[cfg(all(test, target_os = "linux"))]
    crate::heap_probe::start_activation();
    let installed = match installation::activate(
        &mut session.storage,
        &LAYOUT,
        &staging_name,
        origin,
        mode,
        rotations,
    )
    .await
    {
        Ok(activated) => Ok(Installed {
            name,
            version,
            activated,
        }),
        Err(problem) => {
            // Finish or undo a journaled step, and delete the staging directory.
            let recovered = installation::recover(&mut session.storage, &LAYOUT).await;
            let problem = repository::refused(format_args!("cannot install {name}"), problem, mode);
            match recovered {
                Ok(recovery) if completed(&recovery, &name) => Ok(Installed {
                    name,
                    version,
                    activated: match mode {
                        Mode::Install => Activated::Installed,
                        Mode::Upgrade | Mode::UpgradeDiscardingKey | Mode::UpgradeOrDowngrade => {
                            Activated::Upgraded {
                                previous: recovery
                                    .transaction
                                    .and_then(|(transaction, _)| transaction.previous_origin)
                                    .map(Box::new),
                            }
                        }
                    },
                }),
                Ok(_) => Err(problem),
                Err(cleanup) => Err(format!("{problem}; recovery also failed: {cleanup}")),
            }
        }
    };
    #[cfg(feature = "package-services")]
    let installed = services::complete(session, &package, &services, installed).await;
    installed
}

/// Read the name and the version in the manifest at the start of a local
/// archive, without trusting it: they only select the registry entry that will
/// authenticate the archive.
pub async fn read_name_and_version(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    archive: &str,
) -> Result<(String, String), String> {
    let mut source = File::open(vfs, task, Path::from_str(archive), AccessFlags::Read.into())
        .await
        .map_err(|e| error("cannot open package archive", e))?;
    let operation = async {
        let mut parser = TarStreamParser::new();
        let mut block = [0u8; BLOCKSIZE];
        let mut manifest: Option<Vec<u8>> = None;
        while next_block(&mut source, &mut block).await? {
            match parser
                .parse_block(&block)
                .map_err(|_| DAMAGED.to_string())?
            {
                Some(StreamEvent::Entry { filename, size, .. }) => {
                    let path = filename.as_str().map_err(|_| DAMAGED)?;
                    if path != MANIFEST_PATH || manifest.is_some() {
                        break;
                    }
                    if size > MAX_MANIFEST_BYTES {
                        return Err("package rejected: its manifest is too large".to_string());
                    }
                    manifest = Some(Vec::with_capacity(size));
                }
                Some(StreamEvent::Data { data, remaining }) => {
                    let bytes = manifest.as_mut().ok_or_else(|| NO_MANIFEST.to_string())?;
                    bytes.extend_from_slice(data);
                    if remaining == 0 {
                        // The index takes the bytes: no second copy exists.
                        let bytes = manifest.take().unwrap_or_default();
                        // A signed manifest can have members of a later version.
                        return IndexedManifest::decode_signed(bytes)
                            .map(|manifest| {
                                (manifest.name().to_string(), manifest.version().to_string())
                            })
                            .map_err(refused);
                    }
                }
                Some(StreamEvent::End) | None => {}
            }
        }
        Err(NO_MANIFEST.to_string())
    }
    .await;
    let close = source
        .close(vfs)
        .await
        .map_err(|e| error("archive close failed", e));
    match (operation, close) {
        (Err(e), _) => Err(e),
        (Ok(_), Err(e)) => Err(e),
        (Ok(identity), Ok(())) => Ok(identity),
    }
}

/// Install or upgrade a local archive verified with an explicitly chosen
/// developer key (`key_path`), or, with `None`, without authenticating its
/// publisher (hashes are still verified). `rotation_paths` holds the rotation
/// record from the installed developer key to `key_path`, if the key changes,
/// with its signature beside it. Archives trusted through a repository go
/// through `repository::install_archive` instead.
pub async fn install_local(
    session: &mut Session,
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    archive: &str,
    key_path: Option<&str>,
    rotation_paths: &[&str],
    mode: Mode,
) -> Result<Installed, String> {
    let key = match key_path {
        Some(path) => Some(read_public_key(vfs, task, path).await?),
        None => None,
    };
    let mut records = Vec::new();
    for path in rotation_paths {
        let record = read_bounded(vfs, task, path, MAX_ROTATION_BYTES).await?;
        let signature = format!("{path}{SIGNATURE_SUFFIX}");
        let signature = read_bounded(vfs, task, &signature, MAX_SIGNATURE_BYTES).await?;
        records.push((record, signature));
    }
    let source = Source::Local(key.as_ref());
    let rotations = repository::signed_rotations(&records);
    install_verified(session, vfs, task, archive, source, mode, &rotations).await
}

/// The manifest of the installed package `name`, or `None` when it is not
/// installed. It was verified at installation, and the sealed bundle keeps
/// it unchanged, so it is read back without verifying it again.
pub async fn installed_manifest(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    name: &str,
) -> Result<Option<IndexedManifest>, String> {
    if name.is_empty() || name.contains('/') || name.starts_with('.') {
        return Err(format!("invalid package name {name}"));
    }
    let path = format!("{}/{MANIFEST_PATH}", LAYOUT.bundle(name));
    let size = match vfs
        .get_link_statistics_for_task(task, &Path::from_str(&path))
        .await
    {
        Ok(statistics) => statistics.size,
        Err(xila::io_error::Kind::NotFound) => return Ok(None),
        Err(e) => return Err(error(&format!("cannot inspect {path}"), e)),
    };
    if size > MAX_MANIFEST_BYTES as u64 {
        return Err(format!("{path} is too large"));
    }
    let mut bytes = Vec::with_capacity(size as usize);
    File::read_from_path(vfs, task, Path::from_str(&path), &mut bytes)
        .await
        .map_err(|e| error(&format!("cannot read {path}"), e))?;
    IndexedManifest::decode_signed(bytes)
        .map(Some)
        .map_err(|e| format!("invalid manifest of {name}: {e:?}"))
}

pub async fn list(vfs: &VirtualFileSystem, task: TaskIdentifier) -> Result<Vec<String>, String> {
    let mut directory = Directory::open(vfs, task, Path::from_str(INSTALLED_ROOT))
        .await
        .map_err(|e| error("cannot open installed packages", e))?;
    let mut result = Vec::new();
    let operation = async {
        while let Some(entry) = directory
            .read()
            .await
            .map_err(|e| error("cannot list installed packages", e))?
        {
            if entry.kind == Kind::Directory
                && !entry.name.starts_with('.')
                && !matches!(entry.name.as_str(), "." | "..")
            {
                result.push(entry.name);
            }
        }
        result.sort();
        Ok::<_, String>(())
    }
    .await;
    let close = directory
        .close(vfs)
        .await
        .map_err(|e| error("close failed", e));
    operation.and(close)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_tests::{Device, Fixture, SHORTCUT, public_key, signer, write};
    use xila::task;
    use xila_package_manifest::{FORMAT_VERSION, Manifest, ManifestFile};

    fn indexed(manifest: &Manifest) -> IndexedManifest {
        let bytes = xila_package_manifest::encode(manifest)
            .unwrap()
            .into_bytes();
        IndexedManifest::decode(bytes).unwrap()
    }

    fn test_manifest() -> Manifest {
        Manifest {
            schema: None,
            format_version: FORMAT_VERSION,
            name: "example.test.clock".into(),
            version: "1".into(),
            target: "wasm32-wasip1".into(),
            xila_version: running_xila_version(),
            capabilities: alloc::vec![],
            files: alloc::vec![ManifestFile {
                path: "executables/clock.wasm".into(),
                size: 4,
                sha256: "0".repeat(64),
            }],
            metadata: None,
        }
    }

    #[test]
    fn paths_follow_core_hierarchy() {
        assert_eq!(INSTALLED_ROOT, Path::APPLICATION_BUNDLES.as_str());
        let journal_directory = crate::transaction::JOURNAL.rsplit_once('/').unwrap().0;
        assert_eq!(journal_directory, Path::PACKAGE_CONFIGURATION.as_str());
        let download = new_download_path();
        assert!(xila_package_manifest::is_temporary_entry(
            download.rsplit_once('/').unwrap().1
        ));
    }

    #[test]
    fn rejects_unsupported_capabilities_and_missing_wasi_executable() {
        let mut manifest = test_manifest();
        assert!(check_compatibility(&indexed(&manifest), RUNNING_TARGET).is_ok());
        manifest.capabilities.push("network".into());
        assert!(check_compatibility(&indexed(&manifest), RUNNING_TARGET).is_err());
        manifest.capabilities.clear();
        for path in [
            "resources/clock.wasm",
            "executables/clock",
            "executables/nested/clock.wasm",
        ] {
            manifest.files[0].path = path.into();
            assert!(
                check_compatibility(&indexed(&manifest), RUNNING_TARGET).is_err(),
                "{path}"
            );
        }
    }

    fn native_manifest(target: &str) -> Manifest {
        let mut manifest = test_manifest();
        manifest.target = target.into();
        manifest.files[0].path = "executables/clock".into();
        manifest
    }

    #[test]
    fn accepts_a_native_package_for_a_compatible_target() {
        let device = "riscv32imac-unknown-none-elf";
        for (target, accepted) in [
            (device, true),
            ("riscv32imc-unknown-none-elf", true),
            ("riscv32imafc-unknown-none-elf", false),
            ("riscv64imac-unknown-none-elf", false),
            ("thumbv7em-none-eabihf", false),
        ] {
            let manifest = indexed(&native_manifest(target));
            let result = check_compatibility(&manifest, device);
            assert_eq!(result.is_ok(), accepted, "{target}: {result:?}");
            if !accepted {
                let problem = result.unwrap_err();
                assert!(
                    problem.contains(&format!("it targets {target}")),
                    "{problem}"
                );
                assert!(problem.contains(device), "{problem}");
            }
        }
    }

    #[test]
    fn wasip1_is_the_only_webassembly_target_that_runs() {
        for target in [
            "wasm32-wasip2",
            "wasm32-unknown-unknown",
            "wasm32-wasip1-threads",
        ] {
            let mut manifest = test_manifest();
            manifest.target = target.into();
            let problem = check_compatibility(&indexed(&manifest), RUNNING_TARGET).unwrap_err();
            assert!(
                problem.contains("not a WASI Preview 1"),
                "{target}: {problem}"
            );
        }
    }

    #[test]
    fn a_native_package_needs_a_native_executable_and_a_wasm_package_a_module() {
        let mut native = native_manifest(RUNNING_TARGET);
        for path in [
            "executables/clock.wasm",
            "resources/clock",
            "executables/a/clock",
        ] {
            native.files[0].path = path.into();
            let problem = check_compatibility(&indexed(&native), RUNNING_TARGET).unwrap_err();
            assert!(
                problem.contains("no bundled native executable"),
                "{path}: {problem}"
            );
        }
        let mut wasm = test_manifest();
        wasm.files[0].path = "executables/clock".into();
        let problem = check_compatibility(&indexed(&wasm), RUNNING_TARGET).unwrap_err();
        assert!(problem.contains("no bundled WASI executable"), "{problem}");
    }

    #[test]
    fn rejects_incompatible_xila_version() {
        let running = running_xila_version();
        let older_pre_release = (running.major == 0)
            .then(|| running.minor.checked_sub(1))
            .flatten()
            .map(|minor| XilaVersion::new(0, minor));
        for incompatible in [
            Some(XilaVersion::new(
                running.major,
                running.minor.wrapping_add(1),
            )),
            Some(XilaVersion::new(
                running.major.wrapping_add(1),
                running.minor,
            )),
            older_pre_release,
        ]
        .into_iter()
        .flatten()
        {
            let mut manifest = test_manifest();
            manifest.xila_version = incompatible;
            let problem = check_compatibility(&indexed(&manifest), RUNNING_TARGET).unwrap_err();
            assert!(problem.contains(&incompatible.to_string()), "{problem}");
            assert!(problem.contains(&running.to_string()), "{problem}");
        }
    }

    /// The files below `root` with their contents, sorted by path.
    async fn files(device: &Device, root: &str) -> Vec<(String, String)> {
        let mut found = Vec::new();
        let mut pending = alloc::vec![root.to_string()];
        while let Some(path) = pending.pop() {
            let mut directory = Directory::open(device.vfs, device.task, Path::from_str(&path))
                .await
                .unwrap();
            while let Some(entry) = directory.read().await.unwrap() {
                let child = format!("{path}/{}", entry.name);
                match entry.kind {
                    _ if matches!(entry.name.as_str(), "." | "..") => {}
                    Kind::Directory => pending.push(child),
                    _ => {
                        let bytes = repository::read_file(device.vfs, device.task, &child, 4096)
                            .await
                            .unwrap()
                            .unwrap();
                        found.push((
                            child[root.len() + 1..].to_string(),
                            String::from_utf8(bytes).unwrap(),
                        ));
                    }
                }
            }
            directory.close(device.vfs).await.unwrap();
        }
        found.sort();
        found
    }

    /// Extraction writes nothing before the signature check, and a file is complete
    /// only when its size and SHA-256 match. The caller deletes the directory of a
    /// refused archive.
    #[task::test]
    async fn extraction_writes_only_the_files_that_the_signed_manifest_declares() {
        const BLOCK: usize = tar_no_std::BLOCKSIZE;
        let device = Device::new().await;
        let developer = signer(1);
        // Two blocks: a full one and a part of one.
        let program = "x".repeat(BLOCK + 100);
        let mut fixture = Fixture::native("1.0.0", &developer);
        fixture.program_bytes = program.as_bytes();
        let archive = fixture.archive();
        let json = xila_package_manifest::encode(&fixture.manifest()).unwrap();
        let manifest = (MANIFEST_PATH.to_string(), json);
        let hello = |size: usize| ("executables/hello".to_string(), program[..size].to_string());
        let shortcut = (
            "shortcuts/main.json".to_string(),
            String::from_utf8(SHORTCUT.to_vec()).unwrap(),
        );
        let header = |name: &str| {
            archive
                .chunks(BLOCK)
                .position(|block| block.starts_with(name.as_bytes()) && block[name.len()] == 0)
                .unwrap()
                * BLOCK
        };
        let payload = header("executables/hello") + BLOCK;
        let last = header("shortcuts/main.json");
        let end = last + 2 * BLOCK;
        let complete = alloc::vec![manifest.clone(), hello(program.len()), shortcut];

        let mut wrong_hash = archive.clone();
        wrong_hash[payload + BLOCK] ^= 1;
        let extra_file = [&archive[..end], &archive[last..]].concat();
        let mut empty = Fixture::native("1.0.0", &developer);
        empty.program_bytes = b"";
        let empty_json = xila_package_manifest::encode(&empty.manifest()).unwrap();
        let empty_files = alloc::vec![
            (MANIFEST_PATH.to_string(), empty_json),
            hello(0),
            complete[2].clone(),
        ];

        let cases = [
            ("complete", archive.clone(), 1, None, complete.clone()),
            ("empty file", empty.archive(), 1, None, empty_files),
            (
                "wrong key",
                archive.clone(),
                2,
                Some("InvalidSignature"),
                Vec::new(),
            ),
            (
                "wrong hash",
                wrong_hash,
                1,
                Some("InvalidDigest"),
                alloc::vec![manifest.clone(), hello(BLOCK)],
            ),
            (
                "extra file",
                extra_file,
                1,
                Some("UnexpectedEntry"),
                complete.clone(),
            ),
            (
                "part of a block",
                archive[..payload + 10].to_vec(),
                1,
                Some("damaged or not complete"),
                alloc::vec![manifest.clone(), hello(0)],
            ),
            (
                "part of a file",
                archive[..payload + BLOCK].to_vec(),
                1,
                Some("InvalidArchive"),
                alloc::vec![manifest, hello(BLOCK)],
            ),
            (
                "no end of archive",
                archive[..end].to_vec(),
                1,
                Some("InvalidArchive"),
                complete,
            ),
        ];
        for (index, (case, bytes, key, expected, staged)) in cases.into_iter().enumerate() {
            let path = format!("/temporary/{index}.xpk");
            let staging = format!("/temporary/staging-{index}");
            write(device.vfs, device.task, &path, &bytes).await;
            Directory::create(device.vfs, device.task, Path::from_str(&staging))
                .await
                .unwrap();
            let result = extract(
                device.vfs,
                device.task,
                &path,
                &staging,
                Checks {
                    key: Some(&public_key(&signer(key))),
                    archive: None,
                    #[cfg(feature = "stored-native-programs")]
                    index: None,
                },
                &mut [0; 32],
            )
            .await;
            match (result, expected) {
                (Ok(_), None) => {}
                (Err(error), Some(expected)) => {
                    assert!(error.contains(expected), "{case}: {error}")
                }
                (result, _) => panic!("{case}: {:?}", result.err()),
            }
            assert_eq!(files(&device, &staging).await, staged, "{case}");
        }
    }
}
