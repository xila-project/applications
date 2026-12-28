//! The fleet of this device: the devices of one owner that trust the same
//! fleet key. The key signs one list of exact packages for each group.
//!
//! The key selects packages. It authorizes nothing: an installation still needs
//! the root key of a configured repository, the entry and the package key.
//!
//! Three files hold the state of the device. `xila-package fleet device` writes
//! [`CONFIGURATION`] and the first [`LIST`] on a computer, and root or the
//! storage image puts them here. Without [`CONFIGURATION`], the device is in no
//! fleet. [`LIST`] is the last accepted list with its signature. It is also the
//! limit that refuses an older list. Decision record 0082 gives the reasons.

#[cfg(feature = "fleet-report")]
pub mod report;

use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};
use xila::{
    executable::{ExecutableContext, Standard},
    task::TaskIdentifier,
    virtual_file_system::VirtualFileSystem,
};
use xila_package_manager::{
    fleet::{Fleet, MAX_LIST_FILE_BYTES},
    installation::{self, Mode, Storage},
    trust,
};
use xila_package_manifest::{
    FleetConfiguration, FleetList, MAX_MANIFEST_BYTES, MAX_ROTATION_BYTES, Origin, PackageKey,
    SIGNATURE_SUFFIX, SemanticVersion, decode_fleet_configuration, encode_fleet_configuration,
    fleet_list_path, fleet_rotation_path,
};

#[cfg(feature = "package-services")]
use crate::services;

pub mod schedule;

use crate::{
    http, install, repository,
    transaction::{LAYOUT, Session, VirtualStorage},
    write_error_line, write_line,
};
#[cfg(feature = "package-services")]
use portable_atomic::{AtomicBool, Ordering};

pub const CONFIGURATION: &str = "/configuration/system/packages/fleet.json";
pub const LIST: &str = "/configuration/system/packages/fleet.list";
/// The value of the `Authorization` header for the fleet source.
pub const CREDENTIAL: &str = "/configuration/system/packages/fleet.credential";
const MAX_CREDENTIAL_BYTES: usize = 1024;

/// The last accepted list of the fleet of this device, or `None` without a fleet.
pub async fn list(
    vfs: &VirtualFileSystem,
    task: TaskIdentifier,
) -> Result<Option<FleetList>, String> {
    let Some(configuration) = configuration(vfs, task).await? else {
        return Ok(None);
    };
    saved_list(vfs, task, &configuration).await.map(Some)
}

/// Whether the list selects the version of `package`.
pub fn selects(list: &Option<FleetList>, package: &str) -> bool {
    list.as_ref()
        .is_some_and(|list| list.packages().any(|selected| selected.name == package))
}

/// What a person does with a package.
#[derive(Clone, Copy, PartialEq)]
pub enum Change {
    Install,
    /// From an archive that no repository authenticates.
    InstallLocal,
    Remove,
}

/// Say what the next check does with the change of `package` by a person.
pub async fn warn(
    standard: &mut Standard<'static>,
    task: TaskIdentifier,
    package: &str,
    change: Change,
) {
    let list = list(standard.context.virtual_file_system, task).await;
    let list = list.unwrap_or_default();
    let effect = if selects(&list, package) {
        if change == Change::InstallLocal {
            "selects it, but no check can replace a package from a local archive; while it \
             stays, the list removes no package"
        } else {
            "selects it; the next check restores its version"
        }
    } else if change != Change::Remove
        && list.is_some_and(|list| list.remove.iter().any(|name| name == package))
    {
        "removes it; the next check removes it"
    } else {
        return;
    };
    let line = format!("package: warning: {package}: the fleet list {effect}");
    write_error_line(standard, &line).await;
}

/// [`warn`] for the package of `archive`. The installation reports an archive
/// that is not readable.
pub async fn warn_archive(
    standard: &mut Standard<'static>,
    task: TaskIdentifier,
    archive: &str,
    change: Change,
) {
    let vfs = standard.context.virtual_file_system;
    if let Ok((name, _)) = install::read_name_and_version(vfs, task, archive).await {
        warn(standard, task, &name, change).await;
    }
}

/// Whether the device runs an older version of a service than the installed
/// one. A service continues with its program until a restart of the device.
#[cfg(feature = "package-services")]
pub(crate) static RESTART_NEEDED: AtomicBool = AtomicBool::new(false);

const NO_LIST: &str = "the fleet has no saved list; run `sudo package fleet apply`";
const REJECTED: &str = "the fleet list is rejected: ";
const NO_FLEET: &str = "This device is in no fleet.";

/// The fleet of this device, or `None`.
pub async fn configuration(
    vfs: &VirtualFileSystem,
    task: TaskIdentifier,
) -> Result<Option<FleetConfiguration>, String> {
    let Some(bytes) = repository::read_file(vfs, task, CONFIGURATION, MAX_MANIFEST_BYTES).await?
    else {
        return Ok(None);
    };
    decode_fleet_configuration(&bytes)
        .map(Some)
        .map_err(|_| format!("{CONFIGURATION} is damaged; write it again or remove it"))
}

fn fleet(configuration: &FleetConfiguration) -> Fleet<'_> {
    Fleet {
        name: &configuration.fleet,
        group: &configuration.group,
        key: &configuration.key,
    }
}

fn rejected(problem: trust::Error) -> String {
    format!("{REJECTED}{problem}")
}

/// The value of the `Authorization` header in [`CREDENTIAL`]. No message
/// contains it.
async fn credential(
    vfs: &VirtualFileSystem,
    task: TaskIdentifier,
) -> Result<Option<String>, String> {
    let Some(bytes) = repository::read_file(vfs, task, CREDENTIAL, MAX_CREDENTIAL_BYTES).await?
    else {
        return Ok(None);
    };
    let value = String::from_utf8(bytes).unwrap_or_default();
    let value = value.trim_end();
    // Another character could add a header to the request.
    if value.is_empty() || !value.bytes().all(|byte| matches!(byte, b' '..=b'~')) {
        return Err(format!("{CREDENTIAL} has no valid header value"));
    }
    Ok(Some(value.to_string()))
}

/// Download `path` from the fleet source, with the credential of the device.
/// Nothing verifies the file here.
async fn download(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    configuration: &FleetConfiguration,
    path: &str,
    limit: usize,
) -> Result<Vec<u8>, String> {
    let url = format!("{}/{path}", configuration.address);
    let credential = credential(vfs, task).await?;
    http::get_private(vfs, task, &url, credential, limit).await
}

/// Read the list of the fleet source and make it the saved list. Follow the
/// changes of the fleet key. A check without a change writes nothing.
///
/// The key is saved before the list, and only with an accepted list. After a
/// power cut between the two, the new key refuses the saved list, and the next
/// check reads the new one.
async fn update_list(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    configuration: &mut FleetConfiguration,
) -> Result<FleetList, String> {
    // Release the saved list before the connection opens. A missing file reads
    // as an empty one, which has no signature.
    let saved = repository::read_file(vfs, task, LIST, MAX_LIST_FILE_BYTES).await;
    let saved = saved.unwrap_or_else(|problem| {
        xila::log::warning!("Fleet: {problem}");
        None
    });
    let floor = match fleet(configuration).floor(saved.unwrap_or_default()) {
        Ok(floor) => Some(floor),
        // The fleet key signed it, so it is not damaged: root copied the files
        // of two fleets or groups.
        Err(problem @ trust::Error::OtherFleet) => return Err(format!("{LIST}: {problem}")),
        // A damaged file must not block the device.
        Err(_) => {
            xila::log::warning!("Fleet: no usable saved list, so an older list can be accepted");
            None
        }
    };
    let path = fleet_list_path(&configuration.group).map_err(|_| "invalid group name")?;
    let limit = MAX_LIST_FILE_BYTES;
    let file = download(vfs, task, configuration, &path, limit).await?;
    // The library limits the number of records after this generation. So the
    // server cannot make the loop endless.
    let saved_generation = configuration.key.generation;
    let list = loop {
        let problem = match fleet(configuration).verify_list(&file, floor.as_ref()) {
            Ok(list) => break list,
            Err(problem) => problem,
        };
        if problem != trust::Error::InvalidSignature {
            return Err(rejected(problem));
        }
        configuration.key = next_key(vfs, task, configuration, saved_generation)
            .await
            // The first text shows a failed connection to the task.
            .map_err(|detail| format!("{detail}; {}", rejected(problem)))?;
    };
    if configuration.key.generation != saved_generation {
        save(vfs, task, configuration).await?;
    }
    if !floor.is_some_and(|floor| {
        floor.generation == list.key_generation && floor.version == list.version
    }) {
        repository::write_file(vfs, task, LIST, &file).await?;
    }
    Ok(list)
}

/// The key that the record of the next generation gives. `saved` is the generation
/// of the key that the device saved before this check.
async fn next_key(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    configuration: &FleetConfiguration,
    saved: u32,
) -> Result<PackageKey, String> {
    let path = fleet_rotation_path(configuration.key.generation.saturating_add(1));
    let limit = MAX_ROTATION_BYTES;
    let bytes = download(vfs, task, configuration, &path, limit).await?;
    let key = configuration.key.public_key_bytes();
    let limit = trust::signature_limit(key.ok());
    let signed = path.clone() + SIGNATURE_SUFFIX;
    let signature = download(vfs, task, configuration, &signed, limit).await?;
    let record = trust::SignedRotation {
        bytes: &bytes,
        signature: &signature,
    };
    fleet(configuration)
        .next_key(saved, record)
        .map_err(|problem| format!("{path} rejected: {problem}"))
}

/// The result of a check.
#[derive(Default)]
pub(crate) struct Check {
    generation: u32,
    version: u64,
    changed: bool,
    failures: u32,
    /// The packages of this list wait, and only the list was read.
    paused: bool,
    lost_connection: bool,
    /// The device refused an archive after its download, or had no space for it.
    refused_archive: bool,
}

/// `package fleet apply`: run one check and show its result.
pub async fn apply(standard: &mut Standard<'static>, session: &mut Session) -> Result<(), String> {
    let check = check(standard, session, None).await?;
    if check.failures != 0 {
        return Err(format!("failed packages: {}", check.failures));
    }
    if !check.changed {
        let line = format!("Fleet list version {}: no change.", check.version);
        write_line(standard, &line).await?;
    }
    Ok(())
}

/// Stop between two packages after a termination signal.
fn continue_before(
    context: &ExecutableContext,
    task: TaskIdentifier,
    name: &str,
) -> Result<(), String> {
    if context.task_manager.termination_requested(task) {
        return Err(format!("stopped on request before {name}"));
    }
    Ok(())
}

/// Read the list, then install the difference. A failed package does not stop
/// the others, but a failed recovery does. The packages of the list `paused`,
/// with its key generation and its version, wait.
async fn check(
    standard: &mut Standard<'static>,
    session: &mut Session,
    paused: Option<(u32, u64)>,
) -> Result<Check, String> {
    let context = standard.context;
    let vfs = context.virtual_file_system;
    let task = context.task_manager.get_current_task_identifier().await;
    let mut configuration = configuration(vfs, task).await?.ok_or(NO_FLEET)?;
    let list = update_list(vfs, task, &mut configuration).await;
    #[cfg(feature = "fleet-report")]
    if let Err(problem) = &list {
        session.findings = report::Findings::stopped(problem);
    }
    let list = list?;
    let mut check = Check {
        generation: list.key_generation,
        version: list.version,
        paused: paused == Some((list.key_generation, list.version)),
        ..Check::default()
    };
    if check.paused {
        return Ok(check);
    }
    #[cfg(feature = "fleet-report")]
    {
        session.findings.list = Some(Ok(()));
    }
    #[cfg(feature = "package-services")]
    {
        session.allow_services = configuration.allow_services;
    }
    for registry in &list.registries {
        let mut repository = repository::with_address(vfs, task, &registry.url).await;
        for package in &registry.packages {
            let name = &package.name;
            continue_before(context, task, name)?;
            let origin = crate::described_origin(standard, task, name).await;
            let same = |origin: &Origin| origin.archive_sha256 == package.archive_sha256;
            if origin.as_ref().is_some_and(same) {
                continue;
            }
            #[cfg(feature = "package-services")]
            let had_services = services::has(&mut session.storage, name).await;
            session.archive_read = false;
            let installed = match &repository {
                Ok(repository) => {
                    let mode = if !session.storage.exists(&LAYOUT.bundle(name)).await? {
                        Mode::Install
                    } else if origin.is_some_and(|origin| {
                        SemanticVersion::parse(&package.version)
                            > SemanticVersion::parse(&origin.version)
                    }) {
                        // Only this mode keeps the approval of the services
                        // (decision 0064).
                        Mode::Upgrade
                    } else {
                        Mode::UpgradeOrDowngrade
                    };
                    let version = Some(package.version.as_str());
                    session.pinned_archive = Some(package.archive_sha256.clone());
                    repository::install(
                        session,
                        standard,
                        task,
                        name,
                        version,
                        Some(repository),
                        mode,
                    )
                    .await
                }
                Err(problem) => Err(problem.clone()),
            };
            let result = match installed {
                Ok(installed) => Ok(crate::describe(&installed.installed)),
                Err(problem) => match crate::recover_change(session, name).await {
                    Ok(true) => Ok(format!("Changed {name}")),
                    Ok(false) => Err(problem),
                    Err(stopped) => return Err(format!("{name}: {problem}\n{stopped}")),
                },
            };
            #[cfg(feature = "package-services")]
            {
                // An installation without space for its service files is an error, but
                // its archive is installed, and the recovery can finish the services.
                let is_installed = result.is_ok() || {
                    let origin = repository::origin(vfs, task, name).await;
                    origin.is_ok_and(|origin| origin.as_ref().is_some_and(same))
                };
                // Before each write, because a failed write ends the check.
                if is_installed && (had_services || services::has(&mut session.storage, name).await)
                {
                    RESTART_NEEDED.store(true, Ordering::Relaxed);
                }
                crate::write_report(standard, session).await?;
            }
            match result {
                Ok(line) => {
                    check.changed = true;
                    write_line(standard, &line).await?;
                }
                Err(problem) => {
                    check.failures += 1;
                    #[cfg(feature = "fleet-report")]
                    session.findings.failed(name, &problem);
                    // A device can wait 15 seconds for each request.
                    if http::is_connection_failure_to(&registry.url, &problem) {
                        repository = Err(format!(
                            "not checked, an earlier connection to {} failed",
                            registry.url
                        ));
                    }
                    check.lost_connection |= http::is_connection_failure(&problem);
                    check.refused_archive |= session.archive_read;
                    let line = format!("package: {name}: {problem}");
                    write_error_line(standard, &line).await;
                }
            }
        }
    }
    // The device must not lose a function whose replacement failed.
    if check.failures != 0 {
        return Ok(check);
    }
    for name in &list.remove {
        continue_before(context, task, name)?;
        if !session.storage.exists(&LAYOUT.bundle(name)).await? {
            continue;
        }
        #[cfg(feature = "package-services")]
        let had_services = services::has(&mut session.storage, name).await;
        let removed = remove(session, vfs, task, name).await;
        // A removal can fail after the bundle is not installed any more.
        #[cfg(feature = "package-services")]
        if had_services
            && matches!(
                session.storage.exists(&LAYOUT.bundle(name)).await,
                Ok(false)
            )
        {
            RESTART_NEEDED.store(true, Ordering::Relaxed);
        }
        #[cfg(feature = "fleet-report")]
        if let Err(problem) = &removed {
            session.findings.failed(name, problem);
        }
        removed?;
        let line = format!("Removed {name}; its user data is kept.");
        write_line(standard, &line).await?;
        check.changed = true;
    }
    Ok(check)
}

/// Remove `name` and its services. `package remove` has its own copy of these
/// steps: one function for the two adds flash memory to a board without `fleet`.
async fn remove(
    session: &mut Session,
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    name: &str,
) -> Result<(), String> {
    #[cfg(feature = "code-store")]
    {
        session.change_started = true;
    }
    // The removal deletes the origin, so it does not have to be valid.
    if repository::origin(vfs, task, name).await.is_err() {
        session.storage.ignored_record = Some(LAYOUT.origin(name));
    }
    #[cfg(feature = "package-services")]
    services::prepare(&mut session.storage, name, "", &[]).await?;
    let removed = installation::remove(&mut session.storage, &LAYOUT, name).await;
    // After a failure, the next recovery finishes or restores the services.
    #[cfg(feature = "package-services")]
    let finished = services::finish(&mut session.storage, name).await;
    removed.map_err(|problem| format!("cannot remove {name}: {problem}"))?;
    #[cfg(feature = "package-services")]
    finished?;
    Ok(())
}

async fn save(
    vfs: &VirtualFileSystem,
    task: TaskIdentifier,
    configuration: &FleetConfiguration,
) -> Result<(), String> {
    let text = encode_fleet_configuration(configuration).map_err(|_| "invalid fleet")?;
    repository::write_file(vfs, task, CONFIGURATION, text.as_bytes()).await
}

/// The last accepted list. A list that the stored key did not sign, or for
/// another fleet, is an error.
pub async fn saved_list(
    vfs: &VirtualFileSystem,
    task: TaskIdentifier,
    configuration: &FleetConfiguration,
) -> Result<FleetList, String> {
    let file = repository::read_file(vfs, task, LIST, MAX_LIST_FILE_BYTES)
        .await?
        .ok_or(NO_LIST)?;
    verify_saved(configuration, &file)
}

fn verify_saved(configuration: &FleetConfiguration, file: &[u8]) -> Result<FleetList, String> {
    fleet(configuration)
        .verify_list(file, None)
        .map_err(|problem| format!("the saved list is not usable: {problem}"))
}

/// `package fleet status`: compare the saved list with the installed packages.
/// It uses no network.
pub async fn status(standard: &mut Standard<'static>, task: TaskIdentifier) -> Result<(), String> {
    let vfs = standard.context.virtual_file_system;
    let Some(configuration) = configuration(vfs, task).await? else {
        return write_line(standard, NO_FLEET).await;
    };
    let key = configuration.key.public_key_bytes();
    let key = key.map_err(|_| "invalid public key of the fleet")?;
    let list = saved_list(vfs, task, &configuration).await?;
    // One write at the end: each write adds a state to the future.
    let mut text = format!(
        "{}\tgroup {}\t{}\tkey {}, generation {}",
        configuration.fleet,
        configuration.group,
        configuration.address,
        trust::fingerprint(&key),
        configuration.key.generation
    );
    text += &format!("\nList version {}", list.version);
    for package in list.packages() {
        let origin = crate::described_origin(standard, task, &package.name).await;
        let current = origin.is_some_and(|origin| origin.archive_sha256 == package.archive_sha256);
        let state = if current { "installed" } else { "pending" };
        text += &format!("\n{}\t{}\t{state}", package.name, package.version);
    }
    let mut storage = VirtualStorage::new(vfs, task);
    for name in &list.remove {
        if storage.exists(&LAYOUT.bundle(name)).await? {
            text += &format!("\n{name}\tto remove");
        }
    }
    #[cfg(feature = "package-services")]
    if RESTART_NEEDED.load(Ordering::Relaxed) {
        text += "\nrestart-needed: a service still runs its previous program.";
    }
    write_line(standard, &text).await
}
