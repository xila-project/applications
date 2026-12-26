//! The Xila virtual file system as storage for package_manager's
//! crash-consistent installation transactions.

use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};
use portable_atomic::{AtomicBool, Ordering};
use xila::{
    file_system::{Kind, Path},
    task::TaskIdentifier,
    virtual_file_system::{Directory, File, VirtualFileSystem},
};
use xila_package_manager::installation::{self, Layout, RECORD_SUFFIX, Recovery, Storage};

use crate::{install, repository};

/// Journal of the package operation in flight.
pub const JOURNAL: &str = "/configuration/system/packages/transaction.json";

pub const LAYOUT: Layout<'static> = Layout {
    bundles: install::INSTALLED_ROOT,
    origins: repository::ORIGINS,
    journal: JOURNAL,
};

/// One package operation at a time on this device.
static BUSY: AtomicBool = AtomicBool::new(false);

/// Number of the next writes of origin records that fail, for the tests.
#[cfg(test)]
pub static FAILED_ORIGIN_WRITES: portable_atomic::AtomicUsize =
    portable_atomic::AtomicUsize::new(0);

pub struct VirtualStorage {
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    /// A damaged record that reads as missing, so that a removal can delete it.
    pub ignored_record: Option<String>,
}

impl VirtualStorage {
    pub fn new(vfs: &'static VirtualFileSystem, task: TaskIdentifier) -> Self {
        Self {
            vfs,
            task,
            ignored_record: None,
        }
    }

    /// Whether the entry at `path` has no attributes. A power cut during its
    /// creation leaves this state, and the entry then holds no data. The virtual
    /// file system removes such an entry, but it does not open it.
    async fn is_incomplete(&self, path: &str) -> bool {
        self.vfs
            .get_link_statistics_for_task(self.task, &Path::from_str(path))
            .await
            .is_err_and(|e| e == xila::io_error::Kind::MissingAttribute)
    }
}

// The fixed parts of the messages, for a program that must recognize a problem.
pub(crate) const WRITE: &str = "cannot write";
#[cfg(any(feature = "fleet", feature = "package-rollback"))]
pub(crate) const OTHER_ARCHIVE: &str = "another archive than the pinned one";

fn error(context: &str, path: &str, detail: impl core::fmt::Display) -> String {
    format!("{context} {path}: {detail}")
}

impl Storage for VirtualStorage {
    type Error = String;

    async fn exists(&mut self, path: &str) -> Result<bool, String> {
        match self
            .vfs
            .get_link_statistics_for_task(self.task, &Path::from_str(path))
            .await
        {
            Ok(_) | Err(xila::io_error::Kind::MissingAttribute) => Ok(true),
            Err(xila::io_error::Kind::NotFound) => Ok(false),
            Err(e) => Err(error("cannot inspect", path, e)),
        }
    }

    async fn rename(&mut self, from: &str, to: &str) -> Result<(), String> {
        self.vfs
            .rename(self.task, &Path::from_str(from), &Path::from_str(to))
            .await
            .map_err(|e| error("cannot rename", from, e))
    }

    async fn remove(&mut self, path: &str) -> Result<(), String> {
        match self
            .vfs
            .get_link_statistics_for_task(self.task, &Path::from_str(path))
            .await
        {
            Err(xila::io_error::Kind::NotFound) => Ok(()),
            Ok(statistics) if statistics.kind == Kind::Directory => {
                install::remove_tree(self.vfs, self.task, path).await
            }
            Ok(_) | Err(xila::io_error::Kind::MissingAttribute) => self
                .vfs
                .remove(self.task, Path::from_str(path))
                .await
                .map_err(|e| error("cannot remove", path, e)),
            Err(e) => Err(error("cannot inspect", path, e)),
        }
    }

    async fn read(&mut self, path: &str, limit: usize) -> Result<Option<Vec<u8>>, String> {
        if self.ignored_record.as_deref() == Some(path) {
            return Ok(None);
        }
        // Only a new journal can read as missing. An origin pins the package
        // key: without it, an upgrade would accept another key.
        if path.strip_suffix(RECORD_SUFFIX) == Some(JOURNAL) && self.is_incomplete(path).await {
            return Ok(None);
        }
        repository::read_file(self.vfs, self.task, path, limit).await
    }

    async fn write(&mut self, path: &str, bytes: &[u8]) -> Result<(), String> {
        #[cfg(test)]
        if path.starts_with(repository::ORIGINS)
            && FAILED_ORIGIN_WRITES
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                    count.checked_sub(1)
                })
                .is_ok()
        {
            return Err(error(WRITE, path, "injected failure"));
        }
        // Writes everything, then closes the file, which flushes it.
        File::write_to_path(self.vfs, self.task, Path::from_str(path), bytes)
            .await
            .map_err(|e| error(WRITE, path, e))
    }

    async fn list(&mut self, path: &str) -> Result<Vec<String>, String> {
        let mut directory = Directory::open(self.vfs, self.task, Path::from_str(path))
            .await
            .map_err(|e| error("cannot open", path, e))?;
        let mut names = Vec::new();
        let scan = async {
            while let Some(entry) = directory
                .read()
                .await
                .map_err(|e| error("cannot list", path, e))?
            {
                if !matches!(entry.name.as_str(), "." | "..") {
                    names.push(entry.name);
                }
            }
            Ok::<_, String>(())
        }
        .await;
        let close = directory
            .close(self.vfs)
            .await
            .map_err(|e| error("cannot close", path, e));
        scan.and(close)?;
        Ok(names)
    }
}

pub struct PackageLock;

impl Drop for PackageLock {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

pub const BUSY_PROBLEM: &str = "another package operation is running";

pub fn lock() -> Result<PackageLock, String> {
    if BUSY.swap(true, Ordering::Acquire) {
        return Err(BUSY_PROBLEM.to_string());
    }
    Ok(PackageLock)
}

/// Exclusive right to change the installed packages, after recovery of any
/// interrupted operation. Released on drop.
pub struct Session {
    _lock: PackageLock,
    pub storage: VirtualStorage,
    pub recovery: Recovery,
    /// The last installation read its complete archive, or could not write it.
    #[cfg(feature = "fleet")]
    pub archive_read: bool,
    /// A change of the installed packages started, also one that failed.
    #[cfg(all(feature = "fleet", feature = "code-store"))]
    pub change_started: bool,
    /// The administrator accepts the services of the package.
    #[cfg(feature = "package-services")]
    pub allow_services: bool,
    /// The package whose pinned developer key the administrator discards.
    #[cfg(feature = "discard-developer-key")]
    pub discarded_key_package: Option<String>,
    /// The code store for the programs of a native package.
    #[cfg(feature = "stored-native-programs")]
    pub index: Option<&'static dyn crate::code_store::ImageIndex>,
    /// The only archive that the next installation accepts, as a lowercase
    /// hexadecimal SHA-256: the one of the fleet list, or the replaced one.
    #[cfg(any(feature = "fleet", feature = "package-rollback"))]
    pub pinned_archive: Option<String>,
    /// Lines about services that the command did not print yet.
    #[cfg(feature = "package-services")]
    pub report: Vec<String>,
    /// What the check of the fleet found, for the report to the owner.
    #[cfg(feature = "fleet-report")]
    pub findings: crate::fleet::report::Findings,
}

#[cfg(any(feature = "fleet", feature = "package-rollback"))]
impl Session {
    /// Refuse an archive that is not the pinned one.
    pub fn check_archive(&self, sha256: &str) -> Result<(), String> {
        match &self.pinned_archive {
            Some(expected) if expected != sha256 => Err(OTHER_ARCHIVE.into()),
            _ => Ok(()),
        }
    }
}

#[cfg(all(feature = "fleet", feature = "code-store"))]
impl Session {
    /// Whether the code store can have an image without an owner, or miss one.
    pub fn needs_reconciliation(&self) -> bool {
        self.change_started
            || self.recovery.transaction.is_some()
            || !self.recovery.removed.is_empty()
    }
}

/// Take the package lock, create the package directories and recover.
/// The task must already be privileged.
pub async fn begin(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
) -> Result<Session, String> {
    let mut session = Session {
        _lock: lock()?,
        storage: VirtualStorage::new(vfs, task),
        recovery: Recovery::default(),
        #[cfg(feature = "fleet")]
        archive_read: false,
        #[cfg(all(feature = "fleet", feature = "code-store"))]
        change_started: false,
        #[cfg(feature = "package-services")]
        allow_services: false,
        #[cfg(feature = "discard-developer-key")]
        discarded_key_package: None,
        #[cfg(feature = "stored-native-programs")]
        index: None,
        #[cfg(any(feature = "fleet", feature = "package-rollback"))]
        pinned_archive: None,
        #[cfg(feature = "package-services")]
        report: Vec::new(),
        #[cfg(feature = "fleet-report")]
        findings: Default::default(),
    };
    repository::ensure_directory(vfs, task, install::INSTALLED_ROOT).await?;
    repository::ensure_directory(vfs, task, repository::ORIGINS).await?;
    session.recovery = installation::recover(&mut session.storage, &LAYOUT)
        .await
        .map_err(|e| format!("cannot recover the interrupted package operation: {e}"))?;
    #[cfg(feature = "package-services")]
    crate::services::recover(&mut session).await;
    Ok(session)
}

/// A line about an operation that is running or was interrupted, if any.
#[cfg(feature = "package-updates")]
pub async fn unfinished(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
) -> Result<Option<String>, String> {
    let limit = xila_package_manifest::MAX_MANIFEST_BYTES;
    let journal = VirtualStorage::new(vfs, task).read(JOURNAL, limit).await?;
    Ok(journal.map(|journal| {
        let transaction = xila_package_manifest::decode_transaction(&journal);
        let name = transaction.map_or("unknown package".into(), |transaction| transaction.name);
        format!(
            "{name}: unfinished operation. If no other package command is running, run `sudo package recover`."
        )
    }))
}

/// A line describing what recovery did, if anything.
pub fn describe(recovery: &Recovery) -> Option<String> {
    let (transaction, outcome) = recovery.transaction.as_ref()?;
    let operation = match transaction.operation {
        xila_package_manifest::Operation::Install => "installation",
        xila_package_manifest::Operation::Upgrade => "upgrade",
        xila_package_manifest::Operation::Remove => "removal",
    };
    let result = match outcome {
        installation::Outcome::Completed => "completed",
        installation::Outcome::RolledBack => "rolled back",
    };
    Some(format!(
        "Recovered the interrupted {operation} of {}: {result}.",
        transaction.name
    ))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::native_tests::run;
    use xila::task;
    use xila::{file_system::Permissions, users::UserIdentifier};
    use xila_package_manager::installation::{Activated, Mode, Outcome};
    use xila_package_manifest::{
        ORIGIN_FORMAT_VERSION, ORIGIN_SCHEMA_URL, Operation, Origin, PackageKey,
        TRANSACTION_FORMAT_VERSION, TRANSACTION_SCHEMA_URL, Transaction, encode_transaction,
    };

    const NAME: &str = "dev.xila.clock";
    const DATA: &str = "/configuration/applications/dev.xila.clock.json";

    fn origin(version: &str) -> Origin {
        Origin {
            schema: Some(ORIGIN_SCHEMA_URL.into()),
            format_version: ORIGIN_FORMAT_VERSION,
            repository: Some("xila".into()),
            name: NAME.into(),
            version: version.into(),
            archive_sha256: "a".repeat(64),
            package_key: Some(PackageKey {
                generation: 1,
                public_key: "ed25519:11qYAYKxCrfVS/7TyWQHOg7hcvPapiMlrwIaaPcHURo=".into(),
            }),
            previous_version: None,
            previous_archive_sha256: None,
        }
    }

    /// A sealed bundle of `version`, as the installer leaves it after verification.
    async fn bundle(
        vfs: &'static VirtualFileSystem,
        task: TaskIdentifier,
        name: &str,
        version: &str,
    ) {
        let path = format!("{}/{name}", install::INSTALLED_ROOT);
        Directory::create(vfs, task, Path::from_str(&path))
            .await
            .unwrap();
        let executables = format!("{path}/executables");
        Directory::create(vfs, task, Path::from_str(&executables))
            .await
            .unwrap();
        File::write_to_path(
            vfs,
            task,
            Path::from_str(&format!("{executables}/clock-{version}.wasm")),
            b"\0asm",
        )
        .await
        .unwrap();
        File::write_to_path(
            vfs,
            task,
            Path::from_str(&format!("{path}/version")),
            version.as_bytes(),
        )
        .await
        .unwrap();
        for (target, mode) in [(&executables, 0o555), (&path, 0o555)] {
            vfs.set_permissions(
                task,
                Path::from_str(target),
                Permissions::from_octal(mode).unwrap(),
            )
            .await
            .unwrap();
        }
    }

    async fn installed_version(storage: &mut VirtualStorage) -> Option<String> {
        let bytes = storage
            .read(&format!("{}/{NAME}/version", install::INSTALLED_ROOT), 64)
            .await
            .unwrap()?;
        Some(String::from_utf8(bytes).unwrap())
    }

    #[task::test]
    async fn package_operations_on_the_virtual_file_system() {
        let mut standard = testing::initialize(false, false).await;
        let context = standard.context;
        let vfs = context.virtual_file_system;
        let tasks = context.task_manager;
        let task = tasks.get_current_task_identifier().await;

        // The account created by the test harness is a member of sudo.
        let user = context
            .users_manager
            .get_user_identifier("administrator")
            .unwrap();
        assert!(
            context
                .users_manager
                .is_in_group(user, xila::users::names::SUDO_GROUP_IDENTIFIER)
        );
        tasks.set_user(task, user).unwrap();
        for command in [
            &["install", "dev.xila.clock"][..],
            &["upgrade", "dev.xila.clock"],
            #[cfg(feature = "package-rollback")]
            &["rollback", "dev.xila.clock"],
            &["remove", "dev.xila.clock"],
            &["recover"],
            &["repository", "add", "community", "https://example.com"],
            &["repository", "remove", "community"],
            #[cfg(feature = "fleet")]
            &["fleet", "apply"],
        ] {
            let arguments = command
                .iter()
                .map(|word| String::from(*word))
                .collect::<Vec<_>>();
            let error = run(&mut standard, &arguments).await.unwrap_err();
            assert!(error.contains("sudo package"), "{command:?}: {error}");
            assert_eq!(tasks.get_user(task).unwrap(), user);
        }
        let arguments = ["repository", "list"].map(String::from);
        run(&mut standard, &arguments).await.unwrap();
        tasks.set_user(task, UserIdentifier::ROOT).unwrap();

        File::write_to_path(vfs, task, Path::from_str(DATA), b"{\"alarm\":7}")
            .await
            .unwrap();

        // Install, with abandoned temporary entries cleaned on the way in.
        let mut session = begin(vfs, task).await.unwrap();
        assert!(begin(vfs, task).await.is_err(), "operations are serialized");
        bundle(vfs, task, ".incoming-a", "0.1.0").await;
        assert_eq!(
            installation::activate(
                &mut session.storage,
                &LAYOUT,
                ".incoming-a",
                origin("0.1.0"),
                Mode::Install,
                &[],
            )
            .await,
            Ok(Activated::Installed)
        );
        assert_eq!(
            installed_version(&mut session.storage).await.as_deref(),
            Some("0.1.0")
        );
        bundle(vfs, task, ".incoming-abandoned", "0.9.0").await;
        drop(session);
        let mut session = begin(vfs, task).await.unwrap();
        assert_eq!(session.recovery.removed, [".incoming-abandoned"]);

        // An upgrade interrupted right after moving the old bundle aside.
        bundle(vfs, task, ".incoming-b", "0.2.0").await;
        let journal = Transaction {
            schema: Some(TRANSACTION_SCHEMA_URL.into()),
            format_version: TRANSACTION_FORMAT_VERSION,
            operation: Operation::Upgrade,
            name: NAME.into(),
            staging: Some(".incoming-b".into()),
            previous: Some(format!(".previous-{NAME}")),
            origin: Some(origin("0.2.0")),
            previous_origin: Some(origin("0.1.0")),
        };
        session
            .storage
            .write(JOURNAL, encode_transaction(&journal).unwrap().as_bytes())
            .await
            .unwrap();
        session
            .storage
            .rename(
                &LAYOUT.bundle(NAME),
                &LAYOUT.bundle(&format!(".previous-{NAME}")),
            )
            .await
            .unwrap();
        drop(session);
        // Power returns: the next package command finishes the upgrade.
        let mut session = begin(vfs, task).await.unwrap();
        assert_eq!(
            describe(&session.recovery).as_deref(),
            Some("Recovered the interrupted upgrade of dev.xila.clock: completed.")
        );
        assert_eq!(
            session.recovery.transaction.as_ref().unwrap().1,
            Outcome::Completed
        );
        assert_eq!(
            installed_version(&mut session.storage).await.as_deref(),
            Some("0.2.0")
        );
        assert!(
            !session
                .storage
                .exists(&LAYOUT.bundle(&format!(".previous-{NAME}")))
                .await
                .unwrap()
        );
        assert!(!session.storage.exists(JOURNAL).await.unwrap());
        assert!(
            !session
                .storage
                .exists(&format!(
                    "{}/{NAME}/executables/clock-0.1.0.wasm",
                    install::INSTALLED_ROOT
                ))
                .await
                .unwrap(),
            "obsolete files go with the old bundle"
        );
        let origin = installation::origin(&mut session.storage, &LAYOUT, NAME)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(origin.version, "0.2.0");

        // Removal deletes the sealed bundle and its origin, never user data.
        drop(session);
        let arguments = ["remove", NAME].map(String::from);
        run(&mut standard, &arguments).await.unwrap();
        let mut session = begin(vfs, task).await.unwrap();
        assert!(!session.storage.exists(&LAYOUT.bundle(NAME)).await.unwrap());
        assert!(
            installation::origin(&mut session.storage, &LAYOUT, NAME)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            session.storage.read(DATA, 64).await.unwrap().as_deref(),
            Some(&b"{\"alarm\":7}"[..])
        );
        assert_eq!(
            install::list(vfs, task).await.unwrap(),
            Vec::<String>::new()
        );
    }
}
