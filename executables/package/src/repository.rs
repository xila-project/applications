//! Configured package repositories and installation from them.
//!
//! Each repository is pinned to a root key chosen by the user (passed with
//! `--root-key`, or accepted on first use after comparing its fingerprint).
//! Everything else is verified from that key with `xila_package_manager::trust`:
//! root key, repository key, signed entry, then package key. A root can name
//! another root key; the installer saves the keys of the last accepted root.

use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};
use miniserde::{Deserialize, Serialize};
use xila::{
    executable::{ExecutableContext, Standard},
    file_system::{AccessFlags, CreateFlags, Flags, Kind, Path, Permissions},
    task::TaskIdentifier,
    virtual_file_system::{Directory, File, VirtualFileSystem},
};
use xila_package_manager::installation::{self, Mode, Storage};
use xila_package_manager::trust::{self, PolicyFloor, SignedRotation, TrustedRoot};
use xila_package_manifest::{
    INDEX_FORMAT_VERSION, INDEX_PATH, Index, MAX_DEVICE_INDEX_BYTES, MAX_MANIFEST_BYTES,
    MAX_ROTATION_BYTES, NamedKey, ORIGIN_FORMAT_VERSION, ORIGIN_SCHEMA_URL, Origin, ROOT_PATH,
    RegistryEntry, Repository, SIGNATURE_SUFFIX, Suite, SuitePolicy, TRUST_FORMAT_VERSION,
    decode_public_key, decode_repository, decode_rotation, decode_sha256, encode_public_key,
    index_packages, index_versions, root_version_path,
};
use xila_package_verification::{ContentVerifier, MAX_SIGNATURE_BYTES, SuitePublicKey};

use crate::{
    exit_status::contains,
    http::{self, Sink},
    install,
    transaction::{LAYOUT, Session, VirtualStorage},
};

#[cfg(feature = "package-updates")]
pub mod updates;

pub const REPOSITORIES: &str = "/configuration/system/packages/repositories";
pub const ORIGINS: &str = "/configuration/system/packages/installed";

// The fixed parts of the messages, for a program that must recognize a problem.
pub(crate) const WRITE_FAILED: &str = "cannot write download";
pub(crate) const CREATE_DOWNLOAD: &str = "cannot create download file";

fn error(context: &str, detail: impl core::fmt::Display) -> String {
    format!("{context}: {detail}")
}

pub(crate) async fn ensure_directory(
    vfs: &VirtualFileSystem,
    task: TaskIdentifier,
    path: &str,
) -> Result<(), String> {
    let mut current = String::new();
    for part in path.split('/').filter(|part| !part.is_empty()) {
        current.push('/');
        current.push_str(part);
        match Directory::create(vfs, task, Path::from_str(&current)).await {
            Ok(()) | Err(xila::io_error::Kind::AlreadyExists) => {}
            Err(e) => return Err(error(&format!(concat!(text!(create), "{}"), current), e)),
        }
    }
    Ok(())
}

/// Read a file of at most `limit` bytes, or `None` when it does not exist. The
/// read stops at the limit, so a damaged file cannot use all the memory.
pub(crate) async fn read_file(
    vfs: &VirtualFileSystem,
    task: TaskIdentifier,
    path: &str,
    limit: usize,
) -> Result<Option<Vec<u8>>, String> {
    let mut file = match File::open(vfs, task, Path::from_str(path), AccessFlags::Read.into()).await
    {
        Ok(file) => file,
        Err(xila::io_error::Kind::NotFound) => return Ok(None),
        Err(e) => return Err(error(&format!("cannot open {path}"), e)),
    };
    let operation = async {
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 128];
        loop {
            let count = file
                .read(&mut chunk)
                .await
                .map_err(|e| error(&format!("cannot read {path}"), e))?;
            if count == 0 {
                return Ok(Some(bytes));
            }
            if count > limit - bytes.len() {
                return Err(format!("{path} is larger than {limit} bytes"));
            }
            bytes.extend_from_slice(&chunk[..count]);
        }
    }
    .await;
    let close = file
        .close(vfs)
        .await
        .map_err(|e| error(&format!("cannot close {path}"), e));
    match (operation, close) {
        (Err(e), _) | (Ok(_), Err(e)) => Err(e),
        (Ok(bytes), Ok(())) => Ok(bytes),
    }
}

/// Replace `path` atomically: write a sibling, then rename over it.
pub(crate) async fn write_file(
    vfs: &VirtualFileSystem,
    task: TaskIdentifier,
    path: &str,
    bytes: &[u8],
) -> Result<(), String> {
    let temporary = format!("{path}.new");
    let _ = vfs.remove(task, Path::from_str(&temporary)).await;
    File::write_to_path(vfs, task, Path::from_str(&temporary), bytes)
        .await
        .map_err(|e| error(&format!(concat!(text!(write), "{}"), temporary), e))?;
    vfs.rename(task, &Path::from_str(&temporary), &Path::from_str(path))
        .await
        .map_err(|e| error(&format!("cannot replace {path}"), e))
}

fn configuration_path(name: &str) -> String {
    format!("{REPOSITORIES}/{name}.json")
}

/// Format of [`RepositoryState`]. Increment it with each change of the record,
/// except for an optional field that a system can ignore. A system refuses a
/// state of another format, and the user then loses the saved versions.
const STATE_FORMAT_VERSION: u32 = 1;

/// Keep the policy floor, the keys and the versions in one record so a failed
/// write cannot leave one updated without the other.
#[derive(Serialize, Deserialize)]
struct RepositoryState {
    format_version: u32,
    /// Its `root_key` is a root key of the last accepted root.
    repository: Repository,
    minimum_root_policy: SuitePolicy,
    minimum_repository_policy: SuitePolicy,
    minimum_package_policy: SuitePolicy,
    /// Root keys of the last accepted root. Empty before the first one: then
    /// `repository.root_key` is the pin.
    root_keys: Vec<String>,
    /// Repository keys of the last accepted root.
    repository_keys: Vec<String>,
    /// For the warning of `package list`, which uses no network. Absent in the
    /// state of an older system and without a withdrawal.
    withdrawn: Option<Vec<Withdrawn>>,
}

/// An installed version that the repository withdrew.
#[derive(Serialize, Deserialize)]
pub struct Withdrawn {
    pub name: String,
    pub version: String,
    /// At most 96 printable ASCII characters: the index check refuses others.
    pub reason: String,
}

/// Bounds the saved state, which must stay below [`MAX_MANIFEST_BYTES`].
const MAX_WITHDRAWN: usize = 32;

impl RepositoryState {
    /// The state of a repository without an accepted root.
    fn new(repository: Repository) -> Self {
        let floor = PolicyFloor::default();
        Self {
            format_version: STATE_FORMAT_VERSION,
            repository,
            minimum_root_policy: floor.root,
            minimum_repository_policy: floor.repository,
            minimum_package_policy: floor.package,
            root_keys: Vec::new(),
            repository_keys: Vec::new(),
            withdrawn: None,
        }
    }

    fn policy_floor(&self) -> PolicyFloor {
        PolicyFloor {
            root: self.minimum_root_policy,
            repository: self.minimum_repository_policy,
            package: self.minimum_package_policy,
        }
    }

    /// Authenticate a `root.json` that is not older than the accepted one,
    /// with the root keys of that one or with the pin.
    fn verify_root(&self, root: &[u8], signature: &[u8]) -> Result<TrustedRoot, trust::Error> {
        let version = self.repository.root_version;
        let floor = self.policy_floor();
        if self.root_keys.is_empty() {
            let pin = self.repository.root_key_bytes()?;
            return TrustedRoot::bootstrap(root, signature, &[pin], version, floor);
        }
        let keys: Vec<_> = self
            .root_keys
            .iter()
            .filter_map(|key| decode_public_key(key))
            .collect();
        TrustedRoot::resume(root, signature, &keys, version, floor)
    }

    /// Use the keys, the version and the policies of `trusted` from now on.
    fn accept(&mut self, trusted: &TrustedRoot) {
        let keys = |keys: &[NamedKey]| -> Vec<String> {
            keys.iter().map(|key| key.public_key.clone()).collect()
        };
        let floor = trusted.policy_floor();
        self.minimum_root_policy = floor.root;
        self.minimum_repository_policy = floor.repository;
        self.minimum_package_policy = floor.package;
        self.repository.root_version = trusted.version();
        self.root_keys = keys(&trusted.root().root_keys);
        if !self.root_keys.contains(&self.repository.root_key) {
            self.repository.root_key.clone_from(&self.root_keys[0]);
        }
        let repository_keys = keys(&trusted.root().repository_keys);
        // The holder of a removed key can have signed an index with a very high
        // version. It must not block the indexes of the new key.
        if self
            .repository_keys
            .iter()
            .any(|key| !repository_keys.contains(key))
        {
            self.repository.index_version = 0;
        }
        self.repository_keys = repository_keys;
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let text = core::str::from_utf8(bytes).ok()?;
        if let Ok(state) = miniserde::json::from_str::<Self>(text) {
            // The parser ignores an unknown field, so only the version shows
            // that another system wrote this record.
            if state.format_version != STATE_FORMAT_VERSION {
                return None;
            }
            state.repository.validate().ok()?;
            return Some(state);
        }
        // A seeded descriptor has no accepted metadata yet. It can name the
        // root version that its key signed, to follow the versions from there.
        let repository = decode_repository(bytes).ok()?;
        if repository.index_version != 0 {
            return None;
        }
        Some(Self::new(repository))
    }
}

/// One configured repository, or why its saved state is refused.
pub async fn read(
    vfs: &VirtualFileSystem,
    task: TaskIdentifier,
    name: &str,
) -> Result<Repository, String> {
    Ok(load(vfs, task, name).await?.repository)
}

#[cfg(all(test, target_os = "linux"))]
pub async fn list(
    vfs: &VirtualFileSystem,
    task: TaskIdentifier,
) -> Result<Vec<Repository>, String> {
    Ok(list_states(vfs, task)
        .await?
        .into_iter()
        .map(|state| state.repository)
        .collect())
}

/// Every configured repository, sorted by name.
async fn list_states(
    vfs: &VirtualFileSystem,
    task: TaskIdentifier,
) -> Result<Vec<RepositoryState>, String> {
    let names = names(vfs, task).await?;
    let mut repositories = Vec::with_capacity(names.len());
    for name in names {
        repositories.push(load(vfs, task, &name).await?);
    }
    Ok(repositories)
}

/// The name of every configured repository, sorted.
pub async fn names(vfs: &VirtualFileSystem, task: TaskIdentifier) -> Result<Vec<String>, String> {
    let mut directory = match Directory::open(vfs, task, Path::from_str(REPOSITORIES)).await {
        Ok(directory) => directory,
        Err(xila::io_error::Kind::NotFound) => {
            return Ok(Vec::new());
        }
        Err(e) => return Err(error("cannot open repositories", e)),
    };
    let mut names = Vec::new();
    let scan = async {
        while let Some(entry) = directory
            .read()
            .await
            .map_err(|e| error("cannot list repositories", e))?
        {
            if entry.kind == Kind::File
                && let Some(name) = entry.name.strip_suffix(".json")
            {
                names.push(name.to_string());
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
    names.sort();
    Ok(names)
}

async fn load(
    vfs: &VirtualFileSystem,
    task: TaskIdentifier,
    name: &str,
) -> Result<RepositoryState, String> {
    let bytes = read_file(vfs, task, &configuration_path(name), MAX_MANIFEST_BYTES)
        .await?
        .ok_or_else(|| format!("unknown repository {name}"))?;
    let state =
        RepositoryState::decode(&bytes).ok_or_else(|| format!("the saved state of repository {name} is damaged or from another version of the system; run `package repository remove {name}`, then add the repository again"))?;
    if state.repository.name != name {
        return Err(format!(
            "repository file {name}.json names {}",
            state.repository.name
        ));
    }
    Ok(state)
}

async fn save(
    vfs: &VirtualFileSystem,
    task: TaskIdentifier,
    state: &RepositoryState,
) -> Result<(), String> {
    ensure_directory(vfs, task, REPOSITORIES).await?;
    let text = miniserde::json::to_string(state);
    write_file(
        vfs,
        task,
        &configuration_path(&state.repository.name),
        text.as_bytes(),
    )
    .await
}

pub async fn remove(
    vfs: &VirtualFileSystem,
    task: TaskIdentifier,
    name: &str,
) -> Result<(), String> {
    // Do not read the state: a damaged one must be removable.
    if !names(vfs, task).await?.iter().any(|known| known == name) {
        return Err(format!("unknown repository {name}"));
    }
    vfs.remove(task, Path::from_str(&configuration_path(name)))
        .await
        .map_err(|e| error(&format!("cannot remove repository {name}"), e))
}

/// Read one registry file of at most `limit` bytes from the server of
/// `repository`, or from `files`, a local directory with the layout of the
/// registry. A file that is not in the directory is an error: the installer
/// does not ask the server for it.
async fn read_registry_file(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    repository: &Repository,
    files: Option<&str>,
    path: &str,
    limit: usize,
) -> Result<Vec<u8>, String> {
    let Some(files) = files else {
        return http::get_bytes(vfs, task, &repository.file_url(path), limit).await;
    };
    let path = format!("{files}/{path}");
    read_file(vfs, task, &path, limit).await?.ok_or_else(|| {
        format!(
            concat!("{}: ", text!(registry_file), "{}"),
            repository.name, path
        )
    })
}

async fn fetch_signed(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    repository: &Repository,
    files: Option<&str>,
    path: &str,
    document_limit: usize,
    signature_limit: usize,
) -> Result<(Vec<u8>, Vec<u8>), String> {
    let signature_limit = if cfg!(feature = "slh-dsa-sha2-128s") {
        signature_limit
    } else {
        signature_limit.min(Suite::Ed25519.signature_bytes().expect("supported suite"))
    };
    let bytes = read_registry_file(vfs, task, repository, files, path, document_limit).await?;
    let signature = read_registry_file(
        vfs,
        task,
        repository,
        files,
        &format!("{path}{SIGNATURE_SUFFIX}"),
        signature_limit,
    )
    .await
    .map_err(|problem| {
        // The signature of a later suite can be longer than each known one.
        if contains(&problem, LARGER) {
            not_supported(&repository.name, path, problem)
        } else {
            problem
        }
    })?;
    Suite::from_signature(&signature)
        .map_err(|problem| rejected(&repository.name, path, problem))?;
    Ok((bytes, signature))
}

/// The part of the message about a file or a response above its limit.
const LARGER: &[u8] = b" larger than ";

/// Why this version of the installer cannot read `path`.
fn not_supported(repository: &str, path: &str, problem: impl core::fmt::Display) -> String {
    format!("{repository}: {path} not supported: {problem}")
}

pub(crate) fn rejected(repository: &str, path: &str, problem: impl core::fmt::Display) -> String {
    format!(
        concat!("{}: {}", text!(rejected), "{}"),
        repository, path, problem
    )
}

/// The versions in a root or an index that is not authenticated.
#[derive(Deserialize)]
struct Header {
    format_version: u32,
    version: Option<u64>,
}

impl Header {
    fn read(root: &[u8]) -> Option<Self> {
        miniserde::json::from_str(core::str::from_utf8(root).ok()?).ok()
    }
}

/// Why the root or the index was refused. A document of another format fails the
/// signature check or the parser first, so name the two formats instead. The document
/// is not authenticated here: its format version only selects the message.
fn document_rejected(
    repository: &str,
    path: &str,
    format: u32,
    document: &[u8],
    problem: trust::Error,
) -> String {
    match Header::read(document) {
        Some(Header { format_version, .. }) if format_version != format => not_supported(
            repository,
            path,
            format_args!(
                "it has format {format_version}, but this system reads only format {format}; the repository or the system needs an update"
            ),
        ),
        _ => rejected(repository, path, problem),
    }
}

/// The pin of a repository without an accepted root. Refuse a suite that this
/// build cannot verify before the download, because its longer signature would
/// only look like a response that is too large.
fn pinned_key(repository: &Repository) -> Result<SuitePublicKey, String> {
    let key = repository
        .root_key_bytes()
        .map_err(|_| format!("{}: invalid root key", repository.name))?;
    if !cfg!(feature = "slh-dsa-sha2-128s") && key.suite() != Suite::Ed25519 {
        return Err(not_supported(
            &repository.name,
            "root key",
            "this system cannot verify its signature suite",
        ));
    }
    Ok(key)
}

/// A repository whose root key the user still has to confirm.
pub struct Pending {
    state: RepositoryState,
    pub fingerprint: String,
    /// Whether the key was supplied by the user (no confirmation needed).
    pub pinned: bool,
}

impl Pending {
    pub fn name(&self) -> &str {
        &self.state.repository.name
    }

    pub fn root_key(&self) -> &str {
        &self.state.repository.root_key
    }
}

/// Fetch a new repository's root and check it, without saving anything.
pub async fn prepare(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    name: &str,
    url: &str,
    root_key: Option<&str>,
) -> Result<Pending, String> {
    if read_file(vfs, task, &configuration_path(name), MAX_MANIFEST_BYTES)
        .await?
        .is_some()
    {
        return Err(format!("repository {name} already exists"));
    }
    // Validate the name and URL before any network access; the key is set below.
    let placeholder = "ed25519:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    let repository = Repository::new(
        name,
        url.trim_end_matches('/'),
        root_key.unwrap_or(placeholder),
    )
    .map_err(|_| "invalid repository name, HTTPS URL or suite-tagged root key".to_string())?;
    let pinned_key = root_key.map(|_| pinned_key(&repository)).transpose()?;
    let (bytes, signature) = fetch_signed(
        vfs,
        task,
        &repository,
        None,
        ROOT_PATH,
        MAX_MANIFEST_BYTES,
        pinned_key.map_or(MAX_SIGNATURE_BYTES, |key| trust::signature_limit([key])),
    )
    .await?;
    let mut state = RepositoryState::new(repository);
    let (trusted, key) = match pinned_key {
        Some(key) => (state.verify_root(&bytes, &signature), key),
        None => match TrustedRoot::first_use(&bytes, &signature) {
            Ok((trusted, key)) => (Ok(trusted), key),
            Err(problem) => {
                return Err(document_rejected(
                    name,
                    ROOT_PATH,
                    TRUST_FORMAT_VERSION,
                    &bytes,
                    problem,
                ));
            }
        },
    };
    let trusted =
        trusted.map_err(|e| document_rejected(name, ROOT_PATH, TRUST_FORMAT_VERSION, &bytes, e))?;
    state.repository.root_key = encode_public_key(&key);
    state.accept(&trusted);
    Ok(Pending {
        state,
        fingerprint: trust::fingerprint(&key),
        pinned: pinned_key.is_some(),
    })
}

/// Save a confirmed repository after a first successful synchronization.
pub async fn add(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    pending: Pending,
) -> Result<Repository, String> {
    let vfs = context.virtual_file_system;
    if read_file(
        vfs,
        task,
        &configuration_path(pending.name()),
        MAX_MANIFEST_BYTES,
    )
    .await?
    .is_some()
    {
        return Err(format!("repository {} already exists", pending.name()));
    }
    // Save nothing before the index is accepted: a refused repository must not
    // stay configured.
    let (state, _, _) = synchronize(context, task, pending.state, None, Persist::ReadOnly).await?;
    save(vfs, task, &state).await?;
    Ok(state.repository)
}

/// Authenticate the current root and make it the accepted root of `state`.
///
/// When the known root keys did not sign it, follow each version that the
/// registry keeps from the accepted one. Each version must have the signature
/// of the version before it.
async fn synchronize_root(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    state: &mut RepositoryState,
    files: Option<&str>,
) -> Result<TrustedRoot, String> {
    let name = state.repository.name.clone();
    if state.root_keys.is_empty() {
        pinned_key(&state.repository)?;
    }
    // A later root key can have a longer signature than the known keys.
    let (root, signature) = fetch_signed(
        vfs,
        task,
        &state.repository,
        files,
        ROOT_PATH,
        MAX_MANIFEST_BYTES,
        MAX_SIGNATURE_BYTES,
    )
    .await?;
    let mut result = state.verify_root(&root, &signature);
    let accepted = state.repository.root_version;
    if result.as_ref().err() == Some(&trust::Error::InvalidSignature)
        && accepted != 0
        && let Some(Header {
            format_version: TRUST_FORMAT_VERSION,
            version: Some(current),
        }) = Header::read(&root)
    {
        // The server chooses `current`, but each step needs a new signature,
        // so it cannot make this loop longer than the chain of signed roots.
        for version in accepted..current {
            let path = root_version_path(version);
            let (step, signature) = fetch_signed(
                vfs,
                task,
                &state.repository,
                files,
                &path,
                MAX_MANIFEST_BYTES,
                MAX_SIGNATURE_BYTES,
            )
            .await?;
            let trusted = state
                .verify_root(&step, &signature)
                .map_err(|e| rejected(&name, &path, e))?;
            if trusted.version() != version {
                return Err(format!(
                    "{name}: {path} holds version {}",
                    trusted.version()
                ));
            }
            state.accept(&trusted);
        }
        result = state.verify_root(&root, &signature);
    }
    let trusted =
        result.map_err(|e| document_rejected(&name, ROOT_PATH, TRUST_FORMAT_VERSION, &root, e))?;
    state.accept(&trusted);
    Ok(trusted)
}

/// Authenticate the current root and index, refusing anything older than
/// what this device already accepted.
///
/// With [`Persist::Save`], a new root is saved before the index is read. An
/// index that is refused, for example an expired one, must not keep a removed
/// root key in use. The second write occurs only for a new index version, so that
/// periodic checks do not wear the flash memory. A registry must give each new
/// root or index a new version.
async fn synchronize(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    mut state: RepositoryState,
    files: Option<&str>,
    persist: Persist,
) -> Result<(RepositoryState, TrustedRoot, Index), String> {
    let vfs = context.virtual_file_system;
    let saved_version = state.repository.root_version;
    let trusted = synchronize_root(vfs, task, &mut state, files).await?;
    if persist == Persist::Save && state.repository.root_version != saved_version {
        save(vfs, task, &state).await?;
    }
    let repository = &mut state.repository;
    let name = &repository.name;
    let (index, index_signature) = fetch_signed(
        vfs,
        task,
        repository,
        files,
        INDEX_PATH,
        MAX_DEVICE_INDEX_BYTES,
        trusted.repository_signature_limit(),
    )
    .await?;
    // Board firmware starts the clock at its build date or later, and the
    // verified HTTPS client refuses an earlier time. So the time is a lower
    // bound that needs no build date here. A late clock can accept an index
    // that expired after the build.
    let now = context
        .time_manager
        .realtime_seconds()
        .ok()
        .and_then(|seconds| u64::try_from(seconds).ok())
        .ok_or_else(|| format!("{name}: cannot check the expiry of {INDEX_PATH}, set the clock"))?;
    let index = trusted
        .verify_index(
            &index,
            &index_signature,
            repository.index_version,
            Some(now),
        )
        .map_err(|e| {
            let hint = match e {
                trust::Error::Expired => "; compare the clock of this device with `date`",
                _ => "",
            };
            document_rejected(name, INDEX_PATH, INDEX_FORMAT_VERSION, &index, e) + hint
        })?;
    let index_changed = repository.index_version != index.version;
    repository.index_version = index.version;
    if index_changed {
        state.withdrawn = withdrawn_packages(vfs, task, &state.repository.name, &index).await?;
        if persist == Persist::Save {
            save(vfs, task, &state).await?;
        }
    }
    Ok((state, trusted, index))
}

/// The installed packages of `repository` whose version `index` withdraws. An
/// index without a withdrawal reads no file.
async fn withdrawn_packages(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    repository: &str,
    index: &Index,
) -> Result<Option<Vec<Withdrawn>>, String> {
    if index.files.iter().all(|file| file.withdrawn.is_none()) {
        return Ok(None);
    }
    let mut withdrawn = Vec::new();
    for name in install::list(vfs, task).await? {
        // `package list` reports a damaged record. It must not stop an upgrade.
        let Ok(Some(origin)) = origin(vfs, task, &name).await else {
            continue;
        };
        if origin.repository.as_deref() == Some(repository)
            && let Some(reason) = trust::withdrawal(index, &name, &origin.version)
        {
            withdrawn.push(Withdrawn {
                name,
                version: origin.version,
                reason: reason.into(),
            });
            if withdrawn.len() == MAX_WITHDRAWN {
                break;
            }
        }
    }
    Ok(Some(withdrawn).filter(|withdrawn| !withdrawn.is_empty()))
}

/// The withdrawn versions that each repository state holds, with the name of the
/// repository. A version can be replaced since the state was saved. `package
/// repository list` reports a damaged state.
pub async fn withdrawn(
    vfs: &VirtualFileSystem,
    task: TaskIdentifier,
) -> Result<Vec<(String, Withdrawn)>, String> {
    let mut withdrawn = Vec::new();
    for name in names(vfs, task).await? {
        if let Ok(state) = load(vfs, task, &name).await {
            let versions = state.withdrawn.into_iter().flatten();
            withdrawn.extend(versions.map(|version| (name.clone(), version)));
        }
    }
    Ok(withdrawn)
}

pub(crate) struct Match {
    repository: Repository,
    trusted: TrustedRoot,
    index: Index,
    entry: RegistryEntry,
}

/// Whether a lookup records the newly accepted root and index versions.
/// Read-only commands run unprivileged and cannot; they still refuse
/// anything older than what the device already accepted.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Persist {
    Save,
    ReadOnly,
}

/// Where a lookup takes its authenticated index from. The value only moves into
/// [`find`], so a box for the large variant would only add an allocation.
#[allow(clippy::large_enum_variant)]
enum Metadata<'a> {
    /// From the server, or from a local directory of registry files.
    Fetch(RepositoryState, Option<&'a str>),
    /// A root and an index that are already authenticated.
    #[cfg(feature = "package-updates")]
    Authenticated(Repository, TrustedRoot, Index),
}

async fn find(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    metadata: Metadata<'_>,
    name: &str,
    version: Option<&str>,
    persist: Persist,
) -> Result<Option<Match>, String> {
    let vfs = context.virtual_file_system;
    let (repository, files, trusted, index) = match metadata {
        Metadata::Fetch(state, files) => {
            let (state, trusted, index) = synchronize(context, task, state, files, persist).await?;
            (state.repository, files, trusted, index)
        }
        #[cfg(feature = "package-updates")]
        Metadata::Authenticated(repository, trusted, index) => (repository, None, trusted, index),
    };
    let paths = match trust::candidates(&index, name, version) {
        Ok(paths) => paths,
        Err(trust::Error::NotListed) => return Ok(None),
        Err(e) => {
            let problem = rejected(&repository.name, name, e);
            let reason = version.and_then(|version| trust::withdrawal(&index, name, version));
            return Err(match reason {
                // The registry selects this text, so it has its own line: a program
                // reads only the first one.
                Some(reason) => format!("{problem}\n{reason}"),
                None => problem,
            });
        }
    };
    for path in paths {
        let (bytes, signature) = fetch_signed(
            vfs,
            task,
            &repository,
            files,
            &path,
            MAX_MANIFEST_BYTES,
            trusted.repository_signature_limit(),
        )
        .await?;
        trust::check_listed(&index, &path, &bytes)
            .map_err(|e| rejected(&repository.name, &path, e))?;
        let entry = trusted
            .verify_entry(&bytes, &signature)
            .map_err(|e| rejected(&repository.name, &path, e))?;
        if entry.name != name || trust::entry_path(&entry.name, &entry.version) != path {
            return Err(rejected(&repository.name, &path, trust::Error::NotListed));
        }
        let running = install::running_xila_version();
        let targets = [
            install::WASM_TARGET,
            install::RUNNING_TARGET,
            #[cfg(feature = "python-packages")]
            xila_package_manifest::PYTHON_TARGET,
        ];
        if targets
            .into_iter()
            .any(|target| trust::compatible(&entry, target, running))
        {
            return Ok(Some(Match {
                repository,
                trusted,
                index,
                entry,
            }));
        }
    }
    Ok(None)
}

/// Fetch the rotation records from the installed package key to the key of
/// `found`. Refuse an upgrade that the installed origin does not permit, so
/// that it stops before the archive is read. The activation checks it again.
async fn rotation_records(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    found: &Match,
    files: Option<&str>,
    installed: Option<&Origin>,
    mode: Mode,
) -> Result<Vec<(Vec<u8>, Vec<u8>)>, String> {
    let mut records = Vec::new();
    if let Some(key) = installed.and_then(|origin| origin.package_key.as_ref()) {
        let mut current = key
            .public_key_bytes()
            .map_err(|_| "invalid installed package key")?;
        found
            .trusted
            .check_package_role(&current)
            .map_err(|problem| rejected(&found.repository.name, &found.entry.name, problem))?;
        let offered = found.entry.package_key.generation;
        let generations = trust::rotation_generations(key.generation, offered)
            .map_err(|problem| rejected(&found.repository.name, &found.entry.name, problem))?;
        for generation in generations {
            let path = trust::rotation_path(&found.entry.name, generation);
            let (bytes, signature) = fetch_signed(
                vfs,
                task,
                &found.repository,
                files,
                &path,
                MAX_ROTATION_BYTES,
                trust::signature_limit([current]),
            )
            .await?;
            trust::check_listed(&found.index, &path, &bytes)
                .map_err(|problem| rejected(&found.repository.name, &path, problem))?;
            // The index authenticates these bytes. Installation verifies each
            // rotation signature and checks continuity before activation.
            current = decode_rotation(&bytes)
                .and_then(|rotation| {
                    decode_public_key(&rotation.new_key)
                        .ok_or(xila_package_manifest::Error::InvalidRotation)
                })
                .map_err(|problem| {
                    rejected(
                        &found.repository.name,
                        &path,
                        trust::Error::Metadata(problem),
                    )
                })?;
            found
                .trusted
                .check_package_role(&current)
                .map_err(|problem| rejected(&found.repository.name, &path, problem))?;
            records.push((bytes, signature));
        }
    }
    match mode {
        Mode::Install => {}
        Mode::Upgrade | Mode::UpgradeDiscardingKey | Mode::UpgradeOrDowngrade => {
            // Without an origin record, the manifest holds the version.
            let version;
            let installed = match installed {
                Some(origin) => installation::Installed::Recorded(origin),
                None => {
                    version = unrecorded_version(vfs, task, &found.entry.name).await?;
                    installation::Installed::Unrecorded(&version)
                }
            };
            installation::check_upgrade::<String>(
                installed,
                &origin_of(found),
                &signed_rotations(&records),
                mode,
            )
            .map_err(|problem| refused("cannot upgrade package", problem, mode))?;
        }
    }
    Ok(records)
}

/// The version in the manifest of a bundle that has no origin record.
async fn unrecorded_version(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    name: &str,
) -> Result<String, String> {
    install::installed_manifest(vfs, task, name)
        .await
        .and_then(|manifest| manifest.ok_or_else(|| "the installed manifest is missing".into()))
        .map(|manifest| manifest.version().into())
        .map_err(|problem| {
            format!(
                "cannot upgrade {name}: {problem}; remove it with `package remove {name}` and install it again"
            )
        })
}

/// Why the installer refuses an upgrade. A downgrade across a key rotation also
/// gets the way to install the version.
pub(crate) fn refused(
    context: impl core::fmt::Display,
    problem: installation::Error<String>,
    mode: Mode,
) -> String {
    let message = format!("{context}: {problem}");
    match problem {
        installation::Error::PackageKey(_) if mode == Mode::UpgradeOrDowngrade => {
            format!(
                "{message}\nThe key of this version is not the pinned key. A version from before a key change is refused. To install it, remove the package first."
            )
        }
        _ => message,
    }
}

pub(crate) fn signed_rotations(records: &[(Vec<u8>, Vec<u8>)]) -> Vec<SignedRotation<'_>> {
    records
        .iter()
        .map(|(bytes, signature)| SignedRotation { bytes, signature })
        .collect()
}

/// Streams the archive to a file while checking its exact size and SHA-256.
struct Download {
    file: File<'static>,
    verifier: Option<ContentVerifier>,
}

impl Sink for Download {
    async fn write(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.verifier
            .as_mut()
            .ok_or("download already finished")?
            .update(bytes)
            .map_err(|_| install::ARCHIVE_MISMATCH.to_string())?;
        let mut offset = 0;
        while offset < bytes.len() {
            let count = self
                .file
                .write(&bytes[offset..])
                .await
                .map_err(|e| error(WRITE_FAILED, e))?;
            if count == 0 {
                return Err(error(WRITE_FAILED, "no progress"));
            }
            offset += count;
        }
        Ok(())
    }
}

async fn download(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    entry: &RegistryEntry,
    path: &str,
) -> Result<(), String> {
    let expected = decode_sha256(&entry.archive.sha256).map_err(|_| "invalid archive digest")?;
    let verifier = ContentVerifier::new(entry.archive.size, expected)
        .map_err(|_| "invalid archive size".to_string())?;
    let file = File::open(
        vfs,
        task,
        Path::from_str(path),
        Flags::new(
            AccessFlags::Write,
            Some(CreateFlags::CREATE_EXCLUSIVE),
            None,
        ),
    )
    .await
    .map_err(|e| error(CREATE_DOWNLOAD, e))?;
    let private = Permissions::from_octal(0o600).ok_or("invalid file mode")?;
    let mut sink = Download {
        file,
        verifier: Some(verifier),
    };
    let result = async {
        vfs.set_permissions(task, Path::from_str(path), private)
            .await
            .map_err(|e| error("cannot protect download", e))?;
        http::get(vfs, task, &entry.archive.url, &mut sink).await?;
        sink.verifier
            .take()
            .ok_or("download already finished")?
            .verify()
            .map_err(|_| install::ARCHIVE_MISMATCH.to_string())
    }
    .await;
    let close = sink
        .file
        .close(vfs)
        .await
        .map_err(|e| error(WRITE_FAILED, e));
    result.and(close)
}

/// The recorded origin of an installed package.
pub async fn origin(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    package: &str,
) -> Result<Option<Origin>, String> {
    installation::origin(&mut VirtualStorage::new(vfs, task), &LAYOUT, package)
        .await
        .map_err(|e| invalid_origin(package, e))
}

/// Why an origin record is refused, with the command that deletes it.
pub fn invalid_origin(package: &str, problem: installation::Error<String>) -> String {
    format!(
        "invalid origin of {package}: {problem}; update the firmware if the record is newer; `package remove {package}` removes the package and this record"
    )
}

/// What was installed, and from where.
pub struct Installed {
    pub installed: install::Installed,
    pub repository: String,
}

/// The repositories a package may come from: the one it was installed
/// from when upgrading, `only` when given, or every configured one.
async fn sources(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    name: &str,
    only: Option<&str>,
    mode: Mode,
) -> Result<(Option<Origin>, Vec<RepositoryState>), String> {
    let installed = origin(vfs, task, name).await?;
    let present = VirtualStorage::new(vfs, task)
        .exists(&LAYOUT.bundle(name))
        .await?;
    let only = match (mode, present, &installed) {
        (Mode::Install, true, _) => {
            let version = installed
                .as_ref()
                .map(|origin| format!(" {}", origin.version))
                .unwrap_or_default();
            return Err(format!(
                "{name}{version} is already installed; use `package upgrade`"
            ));
        }
        (Mode::Install, false, _) => only,
        (Mode::Upgrade | Mode::UpgradeDiscardingKey | Mode::UpgradeOrDowngrade, false, _) => {
            return Err(format!("{name} is not installed"));
        }
        (Mode::Upgrade | Mode::UpgradeDiscardingKey | Mode::UpgradeOrDowngrade, true, None) => only,
        (
            Mode::Upgrade | Mode::UpgradeDiscardingKey | Mode::UpgradeOrDowngrade,
            true,
            Some(origin),
        ) => match (&origin.repository, only) {
            (None, _) => {
                return Err(format!(
                    concat!(
                        "{}",
                        text!(installed_from),
                        "a local archive; upgrade it with --public-key, or remove it and install it again"
                    ),
                    name
                ));
            }
            (Some(from), Some(only)) if from != only => {
                return Err(format!(
                    concat!("{}", text!(installed_from), "{}, not from {}"),
                    name, from, only
                ));
            }
            (Some(from), _) => Some(from.as_str()),
        },
    };
    let repositories = configured(vfs, task, only).await?;
    Ok((installed, repositories))
}

/// The single compatible registry entry for `name` among `repositories`.
async fn resolve(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    repositories: Vec<RepositoryState>,
    files: Option<&str>,
    name: &str,
    version: Option<&str>,
) -> Result<Match, String> {
    let mut matches = Vec::new();
    for repository in repositories {
        if let Some(found) = find(
            context,
            task,
            Metadata::Fetch(repository, files),
            name,
            version,
            Persist::Save,
        )
        .await?
        {
            matches.push(found);
        }
    }
    match matches.len() {
        0 => Err(format!(
            concat!(
                "{}{}",
                text!(no_match),
                "{} or {} in the configured repositories"
            ),
            name,
            version.map(|v| format!(" {v}")).unwrap_or_default(),
            install::PORTABLE_TARGETS,
            install::RUNNING_TARGET,
        )),
        1 => Ok(matches.pop().expect("one match")),
        _ => {
            let names: Vec<&str> = matches.iter().map(|m| m.repository.name.as_str()).collect();
            Err(format!(
                "{name} is available from several repositories ({}); choose one with --repository",
                names.join(", ")
            ))
        }
    }
}

fn origin_of(found: &Match) -> Origin {
    Origin {
        schema: Some(ORIGIN_SCHEMA_URL.into()),
        format_version: ORIGIN_FORMAT_VERSION,
        repository: Some(found.repository.name.clone()),
        name: found.entry.name.clone(),
        version: found.entry.version.clone(),
        archive_sha256: found.entry.archive.sha256.clone(),
        package_key: Some(found.entry.package_key.clone()),
        previous_version: None,
        previous_archive_sha256: None,
    }
}

/// The name of the only repository with the address `url`.
#[cfg(feature = "fleet")]
pub async fn with_address(
    vfs: &VirtualFileSystem,
    task: TaskIdentifier,
    url: &str,
) -> Result<String, String> {
    let mut found = None;
    for name in names(vfs, task).await? {
        // `package repository list` reports a damaged state.
        if read(vfs, task, &name)
            .await
            .is_ok_and(|repository| repository.url == url)
            // The two can have different root keys.
            && found.replace(name).is_some()
        {
            return Err(format!(concat!(text!(several_with_address), "{}"), url));
        }
    }
    found.ok_or_else(|| format!(concat!(text!(none_with_address), "{}"), url))
}

/// Resolve `name` (optionally at `version`) in the configured repositories,
/// verify everything from their root keys, download and install or upgrade it.
#[allow(clippy::too_many_arguments)]
pub async fn install(
    session: &mut Session,
    standard: &mut Standard<'static>,
    task: TaskIdentifier,
    name: &str,
    version: Option<&str>,
    only: Option<&str>,
    mode: Mode,
) -> Result<Installed, String> {
    let context = standard.context;
    let vfs = context.virtual_file_system;
    let (installed, repositories) = sources(vfs, task, name, only, mode).await?;
    let found = resolve(context, task, repositories, None, name, version).await?;
    let records = rotation_records(vfs, task, &found, None, installed.as_ref(), mode).await?;
    let announce = Some(standard);
    let installed = apply(session, announce, vfs, task, &found, &records, None, mode).await?;
    Ok(Installed {
        installed,
        repository: found.repository.name,
    })
}

/// Install or upgrade `found` from the local `archive`, or from a download
/// that is deleted afterwards. `announce` gets the name of the package before
/// its download starts.
#[allow(clippy::too_many_arguments)]
async fn apply(
    session: &mut Session,
    announce: Option<&mut Standard<'static>>,
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    found: &Match,
    records: &[(Vec<u8>, Vec<u8>)],
    archive: Option<&str>,
    mode: Mode,
) -> Result<install::Installed, String> {
    // The refusal comes before the download of the archive.
    #[cfg(any(feature = "fleet", feature = "package-rollback"))]
    session.check_archive(&found.entry.archive.sha256)?;
    let rotations = signed_rotations(records);
    let downloaded = archive.is_none().then(install::new_download_path);
    let path = archive.or(downloaded.as_deref()).unwrap_or_default();
    if let Some(standard) = announce.filter(|_| downloaded.is_some()) {
        let entry = &found.entry;
        let line = format!("Downloading {} {}...", entry.name, entry.version);
        // The change does not depend on this line.
        let _ = crate::write_line(standard, &line).await;
        let _ = standard.out().flush().await;
    }
    let ready = match downloaded {
        Some(_) => download(vfs, task, &found.entry, path).await,
        None => Ok(()),
    };
    #[cfg(feature = "fleet")]
    {
        // A full file system must not cause a download at each check either.
        session.archive_read = ready.as_ref().err().is_none_or(|problem| {
            problem.starts_with(install::ARCHIVE_MISMATCH) || problem.starts_with(WRITE_FAILED)
        });
    }
    let result = match ready {
        Ok(()) => {
            #[cfg(all(feature = "fleet", feature = "code-store"))]
            {
                session.change_started = true;
            }
            let source = install::Source::Registry {
                repository: &found.repository.name,
                entry: &found.entry,
            };
            install::install_verified(session, vfs, task, path, source, mode, &rotations).await
        }
        Err(problem) => Err(problem),
    };
    if downloaded.is_some() {
        let _ = vfs.remove(task, Path::from_str(path)).await;
    }
    result
}

/// The configured repositories, or only `only`; an error when there is none.
async fn configured(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    only: Option<&str>,
) -> Result<Vec<RepositoryState>, String> {
    let repositories = match only {
        Some(only) => alloc::vec![load(vfs, task, only).await?],
        None => list_states(vfs, task).await?,
    };
    if repositories.is_empty() {
        return Err("no repository configured; add one with `package repository add`".into());
    }
    Ok(repositories)
}

/// What one repository offers for `package info`.
pub struct Offer {
    pub repository: String,
    /// Its newest compatible entry, authenticated from its root key; `None`
    /// when it has none, or why the repository could not be checked.
    pub entry: Result<Option<RegistryEntry>, String>,
}

/// The newest compatible entry of `name` (or the entry of `version`) in
/// each of the configured repositories (or only `only`). A repository that
/// cannot be checked is reported in its offer, not fatal, so another one can
/// still describe the package. Read-only: nothing is installed and no
/// repository state is written.
pub async fn available(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    name: &str,
    version: Option<&str>,
    only: Option<&str>,
) -> Result<Vec<Offer>, String> {
    let vfs = context.virtual_file_system;
    let mut offers = Vec::new();
    for repository in configured(vfs, task, only).await? {
        let repository_name = repository.repository.name.clone();
        let entry = find(
            context,
            task,
            Metadata::Fetch(repository, None),
            name,
            version,
            Persist::ReadOnly,
        )
        .await
        .map(|found| found.map(|found| found.entry));
        offers.push(Offer {
            repository: repository_name,
            entry,
        });
    }
    Ok(offers)
}

/// A package listed in a repository's index.
#[derive(Debug, PartialEq, Eq)]
pub struct Listed {
    pub name: String,
    /// Newest listed version (a prerelease only when there is no release).
    pub version: String,
}

/// Packages of `index` whose name contains `query`, ignoring ASCII case.
/// Only the signed index is read: compatibility with this device is checked
/// by `info` and `install`, which fetch the registry entries.
pub fn matching(index: &Index, query: Option<&str>) -> Vec<Listed> {
    let query = query.map(str::to_ascii_lowercase);
    index_packages(index)
        .into_iter()
        .filter(|name| {
            query
                .as_deref()
                .is_none_or(|query| name.to_ascii_lowercase().contains(query))
        })
        .filter_map(|name| {
            let version = index_versions(index, &name, false)
                .into_iter()
                .next()
                .or_else(|| index_versions(index, &name, true).into_iter().next())?
                .to_string();
            Some(Listed { name, version })
        })
        .collect()
}

/// The packages matching `query` in one repository.
pub struct Searched {
    pub repository: String,
    pub packages: Result<Vec<Listed>, String>,
}

/// Search the authenticated index of each configured repository (or only
/// `only`). A repository that cannot be reached is reported, not fatal.
/// Read-only: no repository state is written.
pub async fn search(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    query: Option<&str>,
    only: Option<&str>,
) -> Result<Vec<Searched>, String> {
    let vfs = context.virtual_file_system;
    let mut results = Vec::new();
    for repository in configured(vfs, task, only).await? {
        let name = repository.repository.name.clone();
        let packages = synchronize(context, task, repository, None, Persist::ReadOnly)
            .await
            .map(|(_, _, index)| matching(&index, query));
        results.push(Searched {
            repository: name,
            packages,
        });
    }
    Ok(results)
}

/// Install or upgrade a local archive, trusted through the configured
/// repositories: its registry entry, signed by a repository key, must pin
/// this exact archive (SHA-256 and size), and the package key that entry
/// authorizes must have signed its manifest. Only registry metadata is
/// fetched; the archive itself never leaves the device. With `files`, a local
/// directory gives this metadata, and there is no request.
pub async fn install_archive(
    session: &mut Session,
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    archive: &str,
    files: Option<&str>,
    only: Option<&str>,
    mode: Mode,
) -> Result<Installed, String> {
    let vfs = context.virtual_file_system;
    let (name, version) = install::read_name_and_version(vfs, task, archive).await?;
    let (installed, repositories) = sources(vfs, task, &name, only, mode).await?;
    // Another repository would refuse the root of the directory, and the message
    // would not name the cause.
    if files.is_some() && repositories.len() > 1 {
        return Err("--registry-files needs one repository; choose it with --repository".into());
    }
    let files = files.map(|files| files.trim_end_matches('/'));
    let found = resolve(context, task, repositories, files, &name, Some(&version)).await?;
    let records = rotation_records(vfs, task, &found, files, installed.as_ref(), mode).await?;
    let archive = Some(archive);
    let installed = apply(session, None, vfs, task, &found, &records, archive, mode).await?;
    Ok(Installed {
        installed,
        repository: found.repository.name,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_lowercase_hex_digests_only() {
        let hex = "6976f8d118066b7294ac051160505b2c410fa9213cffa6a7c889946cf6fdbfcd";
        assert_eq!(decode_sha256(hex).unwrap()[..2], [0x69, 0x76]);
        assert!(decode_sha256(&hex.to_uppercase()).is_err());
        assert!(decode_sha256("00").is_err());
    }

    #[test]
    fn a_seeded_repository_has_no_accepted_metadata() {
        let key = SuitePublicKey::from_ed25519(&[7; 32]);
        let mut repository = Repository::new(
            "xila",
            "https://registry.xila.dev",
            &encode_public_key(&key),
        )
        .unwrap();
        let seed = xila_package_manifest::encode_repository(&repository).unwrap();
        let state = RepositoryState::decode(seed.as_bytes()).unwrap();
        assert_eq!(state.repository.root_key_bytes().unwrap(), key);
        assert_eq!(state.policy_floor(), PolicyFloor::default());

        // The seed can name the root version of its key, but no index version.
        repository.root_version = 4;
        let seed = xila_package_manifest::encode_repository(&repository).unwrap();
        let state = RepositoryState::decode(seed.as_bytes()).unwrap();
        assert_eq!(state.repository.root_version, 4);
        repository.index_version = 8;
        let old = xila_package_manifest::encode_repository(&repository).unwrap();
        assert!(RepositoryState::decode(old.as_bytes()).is_none());
    }

    #[test]
    fn refuses_a_state_of_another_format() {
        let key = encode_public_key(&SuitePublicKey::from_ed25519(&[7; 32]));
        let repository = Repository::new("xila", "https://registry.xila.dev", &key).unwrap();
        let seed = xila_package_manifest::encode_repository(&repository).unwrap();
        let state = miniserde::json::to_string(&RepositoryState::new(repository));
        assert!(RepositoryState::decode(state.as_bytes()).is_some());

        // A newer format can add a field, which the parser ignores.
        let field = format!(r#""format_version":{STATE_FORMAT_VERSION},"#);
        let newer = format!(
            r#""format_version":{},"added":1,"#,
            STATE_FORMAT_VERSION + 1
        );
        for replacement in ["", r#""format_version":0,"#, &newer] {
            let other = state.replacen(&field, replacement, 1);
            assert_ne!(other, state);
            assert!(
                RepositoryState::decode(other.as_bytes()).is_none(),
                "{other}"
            );
        }

        // The descriptor of a system image has its own format.
        let current = format!(
            r#""format_version":{}"#,
            xila_package_manifest::REPOSITORY_FORMAT_VERSION
        );
        let old = seed.replacen(&current, r#""format_version":1"#, 1);
        assert_ne!(old, seed);
        assert!(RepositoryState::decode(old.as_bytes()).is_none());
    }

    #[test]
    fn rejects_a_signed_policy_downgrade_after_reloading_state() {
        use ed25519_dalek::{Signer, SigningKey};
        use xila_package_manifest::{ROOT_DOMAIN, Root, encode_root};

        let signer = SigningKey::from_bytes(&[7; 32]);
        let key = SuitePublicKey::from_ed25519(signer.verifying_key().as_bytes());
        let repository_key = SigningKey::from_bytes(&[9; 32]);
        let repository = Repository::new(
            "xila",
            "https://registry.xila.dev",
            &encode_public_key(&key),
        )
        .unwrap();
        let mut root = Root {
            schema: None,
            format_version: TRUST_FORMAT_VERSION,
            version: 3,
            root_keys: alloc::vec![NamedKey {
                id: "root".into(),
                public_key: repository.root_key.clone(),
            }],
            root_policy: SuitePolicy::Ed25519,
            repository_keys: alloc::vec![NamedKey {
                id: "online".into(),
                public_key: encode_public_key(&SuitePublicKey::from_ed25519(
                    repository_key.verifying_key().as_bytes(),
                )),
            }],
            repository_policy: SuitePolicy::Ed25519,
            package_policy: SuitePolicy::HybridRequired,
            firmware_keys: Vec::new(),
        };
        let signed = |root: &Root| {
            let bytes = encode_root(root).unwrap();
            let document = key.document(ROOT_DOMAIN, bytes.as_bytes()).unwrap();
            let mut signature = [Suite::Ed25519 as u8; 65];
            signature[1..].copy_from_slice(&signer.sign(&document.parts().concat()).to_bytes());
            (bytes, signature)
        };
        let (bytes, signature) = signed(&root);
        let mut state = RepositoryState::new(repository);
        let accepted = state.verify_root(bytes.as_bytes(), &signature).unwrap();
        state.accept(&accepted);
        state.repository.index_version = 8;
        let saved = miniserde::json::to_string(&state);
        let mut reloaded = RepositoryState::decode(saved.as_bytes()).unwrap();
        assert_eq!(reloaded.repository, state.repository);
        assert_eq!(reloaded.repository.root_version, 3);
        assert_eq!(reloaded.policy_floor(), accepted.policy_floor());
        assert_eq!(reloaded.root_keys, [root.root_keys[0].public_key.clone()]);
        assert_eq!(
            reloaded.repository_keys,
            [root.repository_keys[0].public_key.clone()]
        );
        root.version += 1;
        root.package_policy = SuitePolicy::Ed25519;
        let (bytes, signature) = signed(&root);
        assert_eq!(
            reloaded.verify_root(bytes.as_bytes(), &signature).err(),
            Some(trust::Error::Unauthorized)
        );
        // Only the saved policy refuses this root.
        reloaded.minimum_package_policy = SuitePolicy::Ed25519;
        assert!(reloaded.verify_root(bytes.as_bytes(), &signature).is_ok());
    }

    #[test]
    fn searches_names_in_the_signed_index() {
        use xila_package_manifest::{INDEX_FORMAT_VERSION, INDEX_SCHEMA_URL, IndexFile};
        let file = |path: &str| IndexFile {
            path: path.into(),
            sha256: "a".repeat(64),
            size: 1,
            withdrawn: None,
        };
        let mut files = alloc::vec![
            file("packages/dev/xila/clock/0.1.0.json"),
            file("packages/dev/xila/clock/0.2.0.json"),
            file("packages/dev/xila/clock/0.3.0-rc.1.json"),
            file("packages/dev/xila/clockwork/1.0.0-rc.1.json"),
            file("packages/example/xila/weather/2.0.0.json"),
        ];
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let index = Index {
            schema: Some(INDEX_SCHEMA_URL.into()),
            format_version: INDEX_FORMAT_VERSION,
            version: 1,
            expires: 2,
            files,
        };
        let listed = |name: &str, version: &str| Listed {
            name: name.into(),
            version: version.into(),
        };
        assert_eq!(
            matching(&index, Some("CLOCK")),
            [
                listed("dev.xila.clock", "0.2.0"),
                listed("dev.xila.clockwork", "1.0.0-rc.1")
            ]
        );
        assert_eq!(matching(&index, None).len(), 3);
        assert_eq!(
            matching(&index, Some("weather")),
            [listed("example.xila.weather", "2.0.0")]
        );
        assert!(matching(&index, Some("developers")).is_empty());
    }

    #[test]
    fn paths_live_under_package_configuration() {
        assert!(REPOSITORIES.starts_with(Path::PACKAGE_CONFIGURATION.as_str()));
        assert!(ORIGINS.starts_with(Path::PACKAGE_CONFIGURATION.as_str()));
        assert_eq!(
            configuration_path("xila"),
            "/configuration/system/packages/repositories/xila.json"
        );
        assert!(install::INSTALLED_ROOT.starts_with("/applications"));
    }
}
