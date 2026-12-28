//! The service files of the installed packages.
//!
//! A package ships `services/<name>.json`. Core starts the services of
//! `/system/services` at boot, so the installer copies each file to
//! `/system/services/<package>.<name>.json` and replaces `@bundle/` with the
//! path of the bundle. A name has no period, so that the last period separates
//! it from the package identifier, which has periods.
//!
//! A bundle and its service files cannot change in one step. Before a change,
//! [`prepare`] writes the marker `<package>.pending`, which names the approved
//! archive, and sets the files aside that the new version does not have. Then
//! the bundle changes, with its own journal. [`finish`] writes the files of the
//! approved archive if it is installed, or gives the old files back. A marker
//! that a power cut leaves makes [`recover`] finish the change. Core ignores a
//! marker and a file that is set aside. Decision record 0064 gives the reasons.

use alloc::{format, string::String, vec::Vec};
use xila::{
    executable::NetworkRights,
    services::{DIRECTORY, MAXIMUM_FILE_SIZE, MAXIMUM_SERVICES, Service, home},
};
use xila_package_manager::installation::{self, RECORD_SUFFIX, Storage};
use xila_package_manifest::IndexedManifest;

use crate::{
    WEBASSEMBLY_RUNTIME,
    install::{self, Installed},
    transaction::{JOURNAL, LAYOUT, Session, VirtualStorage},
};

const SUFFIX: &str = ".json";
const PENDING_SUFFIX: &str = ".pending";
const PREVIOUS_SUFFIX: &str = ".previous";
/// The file system limits the length of `<package>.<name>.json.previous`.
const MAXIMUM_NAME_LENGTH: usize = 64;
const RIGHTS: [(&str, NetworkRights); 3] = [
    ("connect", NetworkRights::CONNECT),
    ("listen", NetworkRights::LISTEN),
    ("resolve", NetworkRights::RESOLVE),
];

/// A service file as the installer writes it.
pub struct ServiceFile {
    /// Its name in the directory of the services.
    pub name: String,
    contents: String,
    network: NetworkRights,
    /// Whether it starts another program than the WebAssembly runtime.
    native: bool,
}

fn path(name: &str) -> String {
    format!("{}/{name}", DIRECTORY.as_str())
}

/// Whether `package` owns the service file `name`.
fn is_owned(name: &str, package: &str) -> bool {
    name.strip_suffix(SUFFIX)
        .and_then(|name| name.rsplit_once('.'))
        .is_some_and(|(owner, _)| owner == package)
}

/// Whether a service of `package` is installed.
#[cfg(feature = "fleet")]
pub async fn has(storage: &mut VirtualStorage, package: &str) -> bool {
    let names = storage.list(DIRECTORY.as_str()).await;
    names.is_ok_and(|names| names.iter().any(|name| is_owned(name, package)))
}

/// The network right that a manifest declares with `capability`.
pub fn network_right(capability: &str) -> Option<NetworkRights> {
    let name = capability.strip_prefix("network.")?;
    RIGHTS
        .iter()
        .find(|(right, _)| *right == name)
        .map(|(_, right)| *right)
}

/// The service files of the bundle in the directory `root`, as they are
/// installed for `package`. More than `limit` files are an error before the
/// first one is in memory.
async fn read(
    storage: &mut VirtualStorage,
    root: &str,
    package: &str,
    limit: usize,
) -> Result<Vec<ServiceFile>, String> {
    let directory = format!("{root}/services");
    let mut services = Vec::new();
    if !storage.exists(&directory).await? {
        return Ok(services);
    }
    let bundle = format!("\"{}/", LAYOUT.bundle(package));
    let mut entries = storage.list(&directory).await?;
    entries.retain(|entry| entry.ends_with(SUFFIX));
    if entries.len() > limit {
        return Err(format!(
            "the device starts at most {MAXIMUM_SERVICES} services"
        ));
    }
    for entry in entries {
        let name = entry.strip_suffix(SUFFIX).unwrap_or_default();
        if name.is_empty() || name.len() > MAXIMUM_NAME_LENGTH || name.contains('.') {
            return Err(format!(
                "the service name {name:?} is empty, is too long or has a period"
            ));
        }
        let bytes = storage
            .read(&format!("{directory}/{entry}"), MAXIMUM_FILE_SIZE)
            .await?
            .unwrap_or_default();
        let contents = String::from_utf8(bytes)
            .unwrap_or_default()
            .replace("\"@bundle/", &bundle);
        let service = Service::from_json(&contents)
            .filter(|_| contents.len() <= MAXIMUM_FILE_SIZE)
            .ok_or_else(|| format!("the service file {entry} is not valid"))?;
        services.push(ServiceFile {
            name: format!("{package}.{entry}"),
            network: service.network,
            native: is_native(&service),
            contents,
        });
    }
    Ok(services)
}

/// The service files of the verified package in `staging`, if this device can
/// run them and the administrator approved them.
///
/// A service starts without a login and can use the devices and, with the right
/// `connect`, the network. So a package gets one only with `--allow-services`.
/// A newer version keeps the approval if the pinned package key ties both
/// versions to one publisher, and if each service is installed with the same or
/// more network rights. A native service must also replace a native service: the
/// administrator approved a WebAssembly service with the limits of its runtime.
/// `newer` tells that a key verified the new version, and that
/// `installation::activate` refuses an older one.
pub async fn check(
    session: &mut Session,
    staging: &str,
    manifest: &IndexedManifest,
    newer: bool,
) -> Result<Vec<ServiceFile>, String> {
    let package = manifest.name();
    let storage = &mut session.storage;
    let mut installed = storage.list(DIRECTORY.as_str()).await?;
    installed.retain(|name| name.ends_with(SUFFIX));
    let others = installed.iter().filter(|name| !is_owned(name, package));
    let limit = MAXIMUM_SERVICES.saturating_sub(others.count());
    let services = read(storage, staging, package, limit).await?;
    if services.is_empty() {
        return if manifest.capabilities().is_empty() {
            Ok(services)
        } else {
            Err(install::CAPABILITIES_REFUSED.into())
        };
    }
    let declared = manifest
        .capabilities()
        .iter()
        .filter_map(|capability| network_right(capability))
        .fold(NetworkRights::NONE, NetworkRights::union);
    if let Some(service) = services
        .iter()
        .find(|service| !declared.contains(service.network))
    {
        return Err(format!(
            "the service {} uses a network right that the manifest does not declare",
            service.name
        ));
    }
    let mut approved = session.allow_services;
    if !approved && newer {
        approved = installation::origin(storage, &LAYOUT, package)
            .await
            .is_ok_and(|origin| origin.is_some_and(|origin| origin.package_key.is_some()));
        for service in &services {
            approved = approved
                && storage
                    .read(&path(&service.name), MAXIMUM_FILE_SIZE)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|bytes| Service::from_json(core::str::from_utf8(&bytes).ok()?))
                    .is_some_and(|installed| {
                        installed.network.contains(service.network)
                            && (!service.native || is_native(&installed))
                    });
        }
    }
    // A removal and a version without services keep the home, and an archive of
    // another publisher can have the same package identifier.
    let mut kept = String::new();
    if let Some(home) = home(&services[0].name)
        && !installed.iter().any(|name| is_owned(name, package))
        && storage.exists(&home).await?
    {
        kept = format!("The services get the data that an earlier installation left in {home}.");
    }
    if !approved {
        if !kept.is_empty() {
            kept.insert(0, '\n');
        }
        return Err(format!(
            concat!(
                text!(services),
                ", {}{}\nTo accept them, and newer versions of them from the same publisher, add --allow-services"
            ),
            describe(&services),
            kept
        ));
    }
    if !kept.is_empty() {
        session.report.push(kept);
    }
    Ok(services)
}

/// Whether `service` starts another program than the WebAssembly runtime.
fn is_native(service: &Service) -> bool {
    service.executable != WEBASSEMBLY_RUNTIME
}

/// The user of the services, what each one starts, and what they can do. The
/// quotes escape the characters that change a terminal.
///
/// The services of a package have one user, so one right `connect` opens the
/// network clients to all of them. Without it, Core refuses them the network
/// devices (Core decision 0429).
fn describe(services: &[ServiceFile]) -> String {
    let home = services.first().and_then(|service| home(&service.name));
    let mut text = format!(
        "as a user of their own with the home {}:",
        home.unwrap_or_default()
    );
    let mut native = false;
    for file in services {
        let Some(service) = Service::from_json(&file.contents) else {
            continue;
        };
        let name = file.name.strip_suffix(SUFFIX).unwrap_or_default();
        text.push_str(&format!(
            "\n  {name:?}: {:?} {:?}, network rights:",
            service.executable, service.arguments
        ));
        for (right, _) in RIGHTS
            .iter()
            .filter(|(_, right)| service.network.contains(*right))
        {
            text.push(' ');
            text.push_str(right);
        }
        if service.network == NetworkRights::NONE {
            text.push_str(" none");
        }
        native |= file.native;
    }
    let connects = |service: &ServiceFile| service.network.contains(NetworkRights::CONNECT);
    text.push_str(if services.iter().any(connects) {
        "\nAll of them can use the HTTP, HTTPS, MQTT and TCP clients of the device."
    } else {
        "\nNone of them can use the network clients of the device."
    });
    if native {
        text.push_str("\nA native program can take full control of the device.");
    }
    text
}

/// Remove the service files of `package` that are not in `wanted`, or only set
/// them aside.
async fn withdraw(
    storage: &mut VirtualStorage,
    package: &str,
    wanted: &[ServiceFile],
    set_aside: bool,
) -> Result<(), String> {
    for name in storage.list(DIRECTORY.as_str()).await? {
        if !is_owned(&name, package) {
            continue;
        }
        let path = path(&name);
        let current = match wanted.iter().find(|service| service.name == name) {
            // A damaged file is not current.
            Some(service) => storage
                .read(&path, MAXIMUM_FILE_SIZE)
                .await
                .is_ok_and(|bytes| bytes.as_deref() == Some(service.contents.as_bytes())),
            None => false,
        };
        if current {
            continue;
        }
        if set_aside {
            let previous = format!("{path}{PREVIOUS_SUFFIX}");
            storage.rename(&path, &previous).await?;
        } else {
            storage.remove(&path).await?;
        }
    }
    Ok(())
}

/// Prepare a change of `package` to the archive `digest` with the services
/// `wanted`: from here on, no boot starts a service that this version does not
/// have. A removal has no archive.
///
/// A marker that is still there names an archive whose services wait for a
/// recovery that failed. Another marker would lose this approval, so a new
/// version waits too. A removal continues and keeps the marker.
pub async fn prepare(
    storage: &mut VirtualStorage,
    package: &str,
    digest: &str,
    wanted: &[ServiceFile],
) -> Result<(), String> {
    let marker = path(&format!("{package}{PENDING_SUFFIX}"));
    let removal = digest.is_empty();
    if !removal {
        finish(storage, package).await.map_err(|problem| {
            format!(
                "cannot recover the services of {package}: {problem}. If `sudo package recover` fails too, run `sudo package remove {package}`, then install it again"
            )
        })?;
    }
    let interrupted = removal && storage.exists(&marker).await?;
    let installed = storage.list(DIRECTORY.as_str()).await?;
    if !interrupted && wanted.is_empty() && !installed.iter().any(|name| is_owned(name, package)) {
        return Ok(());
    }
    // The bundle does not change if this archive is installed.
    if !removal && is_installed(storage, package, digest).await? {
        return Ok(());
    }
    let marked = if interrupted {
        Ok(())
    } else {
        storage.write(&marker, digest.as_bytes()).await
    };
    // A full disk must not prevent a removal, which frees space. Without the
    // marker, a removal that fails leaves the package without its services.
    let set_aside = marked.is_ok();
    if !wanted.is_empty() {
        marked?;
    }
    let withdrawn = withdraw(storage, package, wanted, set_aside).await;
    if withdrawn.is_err() {
        let _ = finish(storage, package).await;
    }
    withdrawn
}

/// Whether the installed bundle of `package` comes from the archive `digest`.
async fn is_installed(
    storage: &mut VirtualStorage,
    package: &str,
    digest: &str,
) -> Result<bool, String> {
    let origin = installation::origin(storage, &LAYOUT, package)
        .await
        .map_err(|problem| format!("cannot read the origin of {package}: {problem}"))?;
    Ok(origin.is_some_and(|origin| origin.archive_sha256 == digest))
}

/// Finish the change that [`prepare`] started for an installation or an upgrade
/// that ended with `installed`.
pub async fn complete(
    session: &mut Session,
    package: &str,
    services: &[ServiceFile],
    installed: Result<Installed, String>,
) -> Result<Installed, String> {
    let finished = finish(&mut session.storage, package).await;
    let installed = installed?;
    finished.map_err(|problem| {
        format!(
            "{package} is installed, but not its services: {problem}. Run `sudo package recover`"
        )
    })?;
    if !services.is_empty() {
        session.report.push(format!(
            "These services start at each boot, {}",
            describe(services)
        ));
    }
    Ok(installed)
}

/// Give `package` the services of its bundle if the change of [`prepare`] took
/// effect, no service without a bundle, or else the files that were there before
/// the change. Do nothing without the marker of [`prepare`], and nothing while
/// the journal of the bundle is open: [`recover`] continues then.
pub async fn finish(storage: &mut VirtualStorage, package: &str) -> Result<(), String> {
    let marker = path(&format!("{package}{PENDING_SUFFIX}"));
    if !storage.exists(&marker).await?
        || storage.exists(JOURNAL).await?
        || storage.exists(&format!("{JOURNAL}{RECORD_SUFFIX}")).await?
    {
        return Ok(());
    }
    // A damaged marker approves nothing.
    let digest = storage.read(&marker, 64).await.ok().flatten();
    let digest = String::from_utf8(digest.unwrap_or_default()).unwrap_or_default();
    let bundle = LAYOUT.bundle(package);
    let changed =
        !storage.exists(&bundle).await? || is_installed(storage, package, &digest).await?;
    if changed {
        let services = read(storage, &bundle, package, MAXIMUM_SERVICES).await?;
        withdraw(storage, package, &services, false).await?;
        for service in &services {
            let path = path(&service.name);
            if !storage.exists(&path).await? {
                storage.write(&path, service.contents.as_bytes()).await?;
            }
        }
    }
    for name in storage.list(DIRECTORY.as_str()).await? {
        let Some(original) = name.strip_suffix(PREVIOUS_SUFFIX) else {
            continue;
        };
        if !is_owned(original, package) {
            continue;
        }
        if changed {
            storage.remove(&path(&name)).await?;
        } else {
            storage.rename(&path(&name), &path(original)).await?;
        }
    }
    storage.remove(&marker).await
}

/// The packages whose change of services did not finish.
pub async fn pending(storage: &mut VirtualStorage) -> Result<Vec<String>, String> {
    let names = storage.list(DIRECTORY.as_str()).await?;
    let packages = names
        .iter()
        .filter_map(|name| name.strip_suffix(PENDING_SUFFIX));
    Ok(packages.map(String::from).collect())
}

const RECOVERED: &str = "Recovered the services of ";

/// Take the first problem of [`recover`] out of its report.
pub fn take_problem(session: &mut Session) -> Option<String> {
    let mut lines = session.report.iter();
    let index = lines.position(|line| !line.starts_with(RECOVERED))?;
    Some(session.report.remove(index))
}

/// Finish each interrupted change, after the recovery of the bundles. A failure
/// is only reported, so that `package remove` can still free space.
pub async fn recover(session: &mut Session) {
    let packages = match pending(&mut session.storage).await {
        Ok(packages) => packages,
        Err(problem) => {
            session.report.push(problem);
            return;
        }
    };
    for package in packages {
        let finished = finish(&mut session.storage, &package).await;
        // The boot did not start all the services of the package. A recovery that
        // fails does not count: it can fail at each boot. One that succeeds deletes
        // its marker, so it causes one restart.
        #[cfg(feature = "fleet")]
        if finished.is_ok() {
            crate::fleet::RESTART_NEEDED.store(true, portable_atomic::Ordering::Relaxed);
        }
        session.report.push(match finished {
            Ok(()) => format!("{RECOVERED}{package}."),
            Err(problem) => format!("cannot recover the services of {package}: {problem}"),
        });
    }
}
