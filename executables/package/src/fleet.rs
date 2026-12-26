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
    installation::{Mode, Storage},
    trust,
};
use xila_package_manifest::{
    FleetConfiguration, FleetList, MAX_MANIFEST_BYTES, MAX_ROTATION_BYTES, Origin, PackageKey,
    SIGNATURE_SUFFIX, SemanticVersion, decode_fleet_configuration, encode_fleet_configuration,
    fleet_list_path, fleet_rotation_path,
};

use crate::{
    http, repository,
    transaction::{LAYOUT, Session},
    write_error_line, write_line,
};

pub const CONFIGURATION: &str = "/configuration/system/packages/fleet.json";
pub const LIST: &str = "/configuration/system/packages/fleet.list";
/// The value of the `Authorization` header for the fleet source.
pub const CREDENTIAL: &str = "/configuration/system/packages/fleet.credential";
const MAX_CREDENTIAL_BYTES: usize = 1024;

const NO_LIST: &str = "the fleet has no saved list; run `sudo package fleet apply`";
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
    format!("the fleet list is rejected: {problem}")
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
    let mut key_changed = false;
    let list = loop {
        let problem = match fleet(configuration).verify_list(&file, floor.as_ref()) {
            Ok(list) => break list,
            Err(problem) => problem,
        };
        if problem != trust::Error::InvalidSignature {
            return Err(rejected(problem));
        }
        // Each record needs a signature of the key before it, and the library
        // limits the generation. So the server cannot make this loop endless.
        configuration.key = next_key(vfs, task, configuration)
            .await
            .map_err(|detail| format!("{detail}; {}", rejected(problem)))?;
        key_changed = true;
    };
    if key_changed {
        save(vfs, task, configuration).await?;
    }
    if !floor.is_some_and(|floor| {
        floor.generation == list.key_generation && floor.version == list.version
    }) {
        repository::write_file(vfs, task, LIST, &file).await?;
    }
    Ok(list)
}

/// The key that the record of the next generation gives.
async fn next_key(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    configuration: &FleetConfiguration,
) -> Result<PackageKey, String> {
    let path = fleet_rotation_path(configuration.key.generation.saturating_add(1));
    let limit = MAX_ROTATION_BYTES;
    let bytes = download(vfs, task, configuration, &path, limit).await?;
    let key = configuration.key.public_key_bytes();
    let limit = trust::signature_limit(key.ok());
    let signed = path.clone() + SIGNATURE_SUFFIX;
    let signature = download(vfs, task, configuration, &signed, limit).await?;
    fleet(configuration)
        .next_key(trust::SignedRotation {
            bytes: &bytes,
            signature: &signature,
        })
        .map_err(|problem| format!("{path} rejected: {problem}"))
}

/// The result of a check.
#[derive(Default)]
struct Check {
    version: u64,
    changed: bool,
    failures: u32,
}

/// `package fleet apply`: run one check and show its result.
pub async fn apply(standard: &mut Standard<'static>, session: &mut Session) -> Result<(), String> {
    let check = check(standard, session).await?;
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
/// the others, but a failed recovery does.
async fn check(standard: &mut Standard<'static>, session: &mut Session) -> Result<Check, String> {
    let context = standard.context;
    let vfs = context.virtual_file_system;
    let task = context.task_manager.get_current_task_identifier().await;
    let mut configuration = configuration(vfs, task).await?.ok_or(NO_FLEET)?;
    let list = update_list(vfs, task, &mut configuration).await?;
    let mut check = Check {
        version: list.version,
        ..Check::default()
    };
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
                    let archive = Some(package.archive_sha256.as_str());
                    repository::install(
                        session,
                        context,
                        task,
                        name,
                        version,
                        Some(repository),
                        mode,
                        archive,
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
            crate::write_report(standard, session).await?;
            match result {
                Ok(line) => {
                    check.changed = true;
                    write_line(standard, &line).await?;
                }
                Err(problem) => {
                    check.failures += 1;
                    // A device can wait 15 seconds for each request.
                    if http::is_connection_failure_to(&registry.url, &problem) {
                        repository = Err(format!(
                            "not checked, an earlier connection to {} failed",
                            registry.url
                        ));
                    }
                    let line = format!("package: {name}: {problem}");
                    write_error_line(standard, &line).await;
                }
            }
        }
    }
    Ok(check)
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
    fleet(configuration)
        .verify_list(&file, None)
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
    write_line(standard, &text).await
}
