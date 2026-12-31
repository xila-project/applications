#![no_std]
extern crate alloc;

xila::internationalization::i18n!("locales");
#[cfg(test)]
extern crate std;

#[macro_use]
mod text;

mod cli;
#[cfg(feature = "code-store")]
pub mod code_store;
mod exit_status;
#[cfg(feature = "fleet")]
mod fleet;
#[cfg(all(test, target_os = "linux"))]
mod heap_probe;
mod http;
mod information;
mod install;
#[cfg(all(test, target_os = "linux"))]
mod native_tests;
mod privilege;
mod repository;
#[cfg(feature = "package-services")]
mod services;
mod transaction;

use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};
use core::num::NonZeroUsize;
#[cfg(feature = "fleet")]
pub use fleet::schedule::start as start_fleet;
#[cfg(feature = "package-updates")]
pub use repository::updates::{CheckError, count_upgrades};
use xila::executable::Standard;
use xila::internationalization::t;
use xila::io_error::Kind;
use xila::task::TaskIdentifier;
use xila::time::ClockSource;
use xila_package_manager::installation::{self, Activated, Mode, Storage};
use xila_package_manifest::{Origin, SemanticVersion};

/// The command without a code store. With `code-store`, a board implements
/// `ExecutableTrait` itself and gives its image index to [`main`].
#[cfg(not(feature = "code-store"))]
pub struct PackageExecutable;

#[cfg(not(feature = "code-store"))]
impl xila::executable::ExecutableTrait for PackageExecutable {
    fn main(standard: Standard<'static>, arguments: Vec<String>) -> xila::executable::MainFuture {
        alloc::boxed::Box::pin(main(standard, arguments))
    }
}

// The records in the bundles are then the only owners of the native images.
#[cfg(not(feature = "stored-native-programs"))]
const _: () = assert!(
    !xila::STARTS_STORED_PROGRAMS,
    "enable `stored-native-programs`: without it the installer retires the images of native \
     programs and accepts an archive with a record"
);

async fn write_line(standard: &mut Standard<'static>, line: &str) -> Result<(), String> {
    match standard.out().write_line(line.as_bytes()).await {
        Ok(_) => Ok(()),
        Err(_) => Err("write failed".into()),
    }
}

/// Write one line to standard error. A failure does not stop the command.
async fn write_error_line(standard: &mut Standard<'static>, line: &str) {
    // Without the network time, TLS refuses each certificate. The HTTPS device
    // then returns only `InvalidState`, so say why.
    let network_time = standard
        .context
        .time_manager
        .synchronization()
        .is_some_and(|synchronization| synchronization.source == ClockSource::Network);
    let explained = line
        .strip_suffix(&Kind::InvalidState.to_string())
        .filter(|start| !network_time && start.contains(http::CONNECTION))
        .map(|start| format!("{start}{}", t!("errors.no_network_time")));
    let line = explained.as_deref().unwrap_or(line);
    let _ = standard.error().write_line(line.as_bytes()).await;
}

/// Write a prompt that stays on its line.
async fn write_prompt(standard: &mut Standard<'static>, prompt: &str) -> Result<(), String> {
    let mut remaining = prompt.as_bytes();
    while !remaining.is_empty() {
        match standard.out().write(remaining).await {
            Ok(count) if count > 0 => remaining = &remaining[count..],
            _ => return Err("write failed".into()),
        }
    }
    standard.out().flush().await.map_err(|e| e.to_string())
}

/// Read one line from standard input; `None` at end of input.
async fn read_line(standard: &mut Standard<'static>) -> Result<Option<String>, String> {
    let mut line = String::new();
    let mut byte = [0u8; 1];
    loop {
        let count = standard
            .input()
            .read(&mut byte)
            .await
            .map_err(|e| e.to_string())?;
        if count == 0 {
            return Ok((!line.is_empty()).then_some(line));
        }
        if byte[0] == b'\n' {
            return Ok(Some(line));
        }
        if line.len() >= 64 {
            return Err("answer too long".into());
        }
        line.push(char::from(byte[0]));
    }
}

/// The recorded origin of a package, to describe it. An origin that cannot be
/// read is a warning here. An upgrade refuses it.
async fn described_origin(
    standard: &mut Standard<'static>,
    task: TaskIdentifier,
    name: &str,
) -> Option<Origin> {
    match repository::origin(standard.context.virtual_file_system, task, name).await {
        Ok(origin) => origin,
        Err(problem) => {
            write_error_line(standard, &format!("package: warning: {problem}")).await;
            None
        }
    }
}

async fn repository_command(
    standard: &mut Standard<'static>,
    operation: cli::RepositoryOperation<'_>,
) -> Result<(), String> {
    let vfs = standard.context.virtual_file_system;
    let task = standard
        .context
        .task_manager
        .get_current_task_identifier()
        .await;
    match operation {
        cli::RepositoryOperation::List => {
            for name in repository::names(vfs, task).await? {
                let repository = match repository::read(vfs, task, &name).await {
                    Ok(repository) => repository,
                    Err(problem) => {
                        write_error_line(standard, &format!("package: warning: {problem}")).await;
                        continue;
                    }
                };
                let key = repository
                    .root_key_bytes()
                    .map(|key| xila_package_manager::trust::fingerprint(&key))
                    .unwrap_or_else(|_| "invalid key".into());
                write_line(
                    standard,
                    &alloc::format!(
                        "{}\t{}\troot key {key}\troot v{} index v{}",
                        repository.name,
                        repository.url,
                        repository.root_version,
                        repository.index_version
                    ),
                )
                .await?;
            }
        }
        cli::RepositoryOperation::Remove { name } => {
            repository::remove(vfs, task, name).await?;
            write_line(standard, &alloc::format!("Removed repository {name}.")).await?;
        }
        cli::RepositoryOperation::Add {
            name,
            url,
            root_key,
            yes,
        } => {
            let pending = repository::prepare(vfs, task, name, url, root_key).await?;
            if !pending.pinned {
                write_line(
                    standard,
                    &alloc::format!(
                        "The transport does not authenticate {url}. Compare this root key with one\nobtained from its publisher another way before trusting it:\n  key:         {}\n  fingerprint: {}",
                        pending.root_key(),
                        pending.fingerprint
                    ),
                )
                .await?;
                if !yes {
                    write_prompt(
                        standard,
                        &format!("Trust this root key for {}? [y/N] ", pending.name()),
                    )
                    .await?;
                    let answer = read_line(standard).await?.unwrap_or_default();
                    if !matches!(answer.trim(), "y" | "Y" | "yes" | "Yes") {
                        return Err("repository not added".into());
                    }
                }
            }
            let fingerprint = pending.fingerprint.clone();
            let added = repository::add(standard.context, task, pending).await?;
            write_line(
                standard,
                &alloc::format!(
                    "Added repository {} (root key {fingerprint}, root v{}, index v{}).",
                    added.name,
                    added.root_version,
                    added.index_version
                ),
            )
            .await?;
        }
    }
    Ok(())
}

/// The path of the WebAssembly runtime, the only program that runs a module.
/// The name of a file does not show its format: Core reads its first bytes.
pub(crate) const WEBASSEMBLY_RUNTIME: &str = "/applications/executables/wasm";

/// The command that starts `file` in the bundle `name`, if it is a program of
/// `kind`.
fn program_command(name: &str, kind: install::ProgramKind, file: &str) -> Option<String> {
    if !kind.matches(file) {
        return None;
    }
    let root = install::INSTALLED_ROOT;
    Some(match kind {
        install::ProgramKind::Native => format!("{root}/{name}/{file}"),
        install::ProgramKind::WebAssembly => {
            format!("{WEBASSEMBLY_RUNTIME} {root}/{name}/{file}")
        }
        #[cfg(feature = "python-packages")]
        install::ProgramKind::Python => {
            format!(
                "{} {root}/{name}/{file}",
                xila_package_manifest::PYTHON_RUNNER
            )
        }
    })
}

/// Write the command for each program of `manifest`, after one line that says
/// what the commands are.
async fn write_manifest_programs(
    standard: &mut Standard<'static>,
    name: &str,
    manifest: &xila_package_manifest::IndexedManifest,
) -> Result<(), String> {
    let kind = install::ProgramKind::of(manifest.target());
    let mut heading = Some("Start it with:");
    for file in manifest.files() {
        let file = file.map_err(|error| format!("invalid package manifest: {error:?}"))?;
        if let Some(command) = program_command(name, kind, &file.path) {
            if let Some(heading) = heading.take() {
                write_line(standard, heading).await?;
            }
            write_line(standard, &command).await?;
        }
    }
    Ok(())
}

/// Write the command for each program of the installed package `name`.
/// A manifest read failure is a warning because the package is already installed.
async fn write_program_paths(
    standard: &mut Standard<'static>,
    vfs: &'static xila::virtual_file_system::VirtualFileSystem,
    task: TaskIdentifier,
    name: &str,
) -> Result<(), String> {
    let manifest = match install::installed_manifest(vfs, task, name).await {
        Ok(Some(manifest)) => manifest,
        Ok(None) => return Ok(()),
        Err(problem) => {
            write_error_line(standard, &format!("package: warning: {problem}")).await;
            return Ok(());
        }
    };
    write_manifest_programs(standard, name, &manifest).await
}

fn describe(installed: &install::Installed) -> String {
    match &installed.activated {
        Activated::Installed => format!("Installed {} {}", installed.name, installed.version),
        Activated::Upgraded {
            previous: Some(previous),
        } => {
            let lower = SemanticVersion::parse(&installed.version)
                < SemanticVersion::parse(&previous.version);
            format!(
                "{} {} from {} to {}",
                if lower { "Downgraded" } else { "Upgraded" },
                installed.name,
                previous.version,
                installed.version
            )
        }
        Activated::Upgraded { previous: None } => {
            format!("Upgraded {} to {}", installed.name, installed.version)
        }
    }
}

/// The name of a new package. After an upgrade, the user knows its programs.
fn new_package(installed: install::Installed) -> Option<String> {
    matches!(installed.activated, Activated::Installed).then_some(installed.name)
}

/// The lines about the developer key that an upgrade discarded, or nothing
/// when the replaced installation pinned none.
#[cfg(feature = "discard-developer-key")]
fn discarded_key(installed: &install::Installed) -> String {
    let Activated::Upgraded {
        previous: Some(previous),
    } = &installed.activated
    else {
        return String::new();
    };
    let Some(pin) = &previous.package_key else {
        return String::new();
    };
    let old = xila_package_manifest::decode_public_key(&pin.public_key)
        .map(|key| xila_package_manager::trust::fingerprint(&key))
        .unwrap_or_else(|| "invalid key".into());
    format!(
        "\nDiscarded the pinned developer key of {}.\nOld key fingerprint: {old}\nNew key fingerprint: none. The next upgrade accepts each key.",
        installed.name
    )
}

/// Write the lines about services that `session` collected.
#[cfg(feature = "package-services")]
async fn write_report(
    standard: &mut Standard<'static>,
    session: &mut transaction::Session,
) -> Result<(), String> {
    for line in core::mem::take(&mut session.report) {
        write_line(standard, &line).await?;
    }
    Ok(())
}

/// Install or upgrade a package from a repository or a local archive.
async fn install_command(
    standard: &mut Standard<'static>,
    session: &mut transaction::Session,
    options: cli::Install<'_>,
    mode: Mode,
) -> Result<(), String> {
    let vfs = standard.context.virtual_file_system;
    let task = standard
        .context
        .task_manager
        .get_current_task_identifier()
        .await;
    let target = options.target();
    let options = options.options;
    #[cfg(feature = "package-services")]
    {
        session.allow_services = options.allow_services;
    }
    #[cfg(feature = "discard-developer-key")]
    let mode = match options.discard_developer_key {
        None => mode,
        Some(name) if mode == Mode::Upgrade => {
            session.discarded_key_package = Some(name.into());
            Mode::UpgradeDiscardingKey
        }
        Some(_) => {
            return Err(
                "--discard-developer-key applies to upgrade without --allow-downgrade".into(),
            );
        }
    };
    if mode == Mode::UpgradeOrDowngrade {
        write_line(
            standard,
            "The user data stay. An older version can fail to read them.",
        )
        .await?;
    }
    let (new_name, line) = match target {
        cli::Target::Package { name, version } => {
            #[cfg(feature = "fleet")]
            fleet::warn(standard, task, name, fleet::Change::Install).await;
            if options.public_key.is_some()
                || options.allow_untrusted
                || options.registry_files.is_some()
            {
                return Err(
                    "--public-key, --allow-untrusted and --registry-files only apply to local archives"
                        .into(),
                );
            }
            let installed = repository::install(
                session,
                standard,
                task,
                name,
                version,
                options.repository,
                mode,
            )
            .await?;
            let line = format!(
                "{} from {}. Verified.",
                describe(&installed.installed),
                installed.repository
            );
            (new_package(installed.installed), line)
        }
        cli::Target::Archive(archive) => {
            #[cfg(feature = "fleet")]
            {
                let change = if options.allow_untrusted || options.public_key.is_some() {
                    fleet::Change::InstallLocal
                } else {
                    fleet::Change::Install
                };
                fleet::warn_archive(standard, task, archive, change).await;
            }
            if options.allow_untrusted || options.public_key.is_some() {
                if options.repository.is_some() {
                    return Err(
                        "--repository does not apply with --public-key or --allow-untrusted".into(),
                    );
                }
                let installed = install::install_local(
                    session,
                    vfs,
                    task,
                    archive,
                    options.public_key,
                    options.rotation.as_slice(),
                    mode,
                )
                .await?;
                let line = if options.allow_untrusted {
                    #[allow(unused_mut)]
                    let mut line =
                        format!("{}. The publisher is NOT verified.", describe(&installed));
                    #[cfg(feature = "discard-developer-key")]
                    if mode == Mode::UpgradeDiscardingKey {
                        line.push_str(&discarded_key(&installed));
                    }
                    line
                } else {
                    format!("{}. Verified.", describe(&installed))
                };
                (new_package(installed), line)
            } else {
                let installed = repository::install_archive(
                    session,
                    standard.context,
                    task,
                    archive,
                    options.registry_files,
                    options.repository,
                    mode,
                )
                .await?;
                let line = format!(
                    "{} through {}. Verified.",
                    describe(&installed.installed),
                    installed.repository
                );
                (new_package(installed.installed), line)
            }
        }
    };
    #[cfg(feature = "package-services")]
    write_report(standard, session).await?;
    write_line(standard, &line).await?;
    drop(line);
    match new_name {
        Some(name) => write_program_paths(standard, vfs, task, &name).await,
        None => Ok(()),
    }
}

/// Reinstall the previous version recorded in the origin of one package.
///
/// The SHA-256 selects the archive: the session refuses each other one, from a
/// repository before the download and from a file before the activation. The
/// rest is a downgrade, with the checks of `package upgrade`.
#[cfg(feature = "package-rollback")]
async fn rollback_command(
    standard: &mut Standard<'static>,
    session: &mut transaction::Session,
    options: cli::Rollback<'_>,
) -> Result<(), String> {
    let name = options.name;
    let origin = if xila_package_manifest::valid_identifier(name) {
        installation::origin(&mut session.storage, &transaction::LAYOUT, name)
            .await
            .map_err(|problem| repository::invalid_origin(name, problem))?
    } else {
        None
    };
    // The origin does not check the order of the two versions, and the mode
    // below also accepts a newer one.
    let Some((origin, (previous, sha256))) = origin
        .as_ref()
        .and_then(|origin| Some((origin, origin.previous()?)))
        .filter(|(origin, (previous, _))| {
            SemanticVersion::parse(previous) < SemanticVersion::parse(&origin.version)
        })
    else {
        return Err(format!("{name} has no recorded older version"));
    };
    session.pinned_archive = Some(sha256.into());
    let named = format!("{name}@{previous}");
    let install = cli::Install {
        package: options.archive.unwrap_or(&named),
        options: cli::Options {
            public_key: options.public_key,
            rotation: None,
            allow_untrusted: false,
            #[cfg(feature = "discard-developer-key")]
            discard_developer_key: None,
            repository: None,
            registry_files: None,
            #[cfg(feature = "package-services")]
            allow_services: options.allow_services,
        },
    };
    install_command(standard, session, install, Mode::UpgradeOrDowngrade).await?;
    #[cfg(feature = "package-services")]
    write_line(
        standard,
        "A running service of the package continues with the old program until the next start of the device.",
    )
    .await?;
    let mut line = format!("The previous version {previous} of {name} is back.");
    if let Some(repository) = &origin.repository {
        line.push_str(&format!(
            " The next upgrade installs {} again while {repository} lists it.",
            origin.version
        ));
    }
    write_line(standard, &line).await
}

/// `package info`: the installed copy offline, or the repositories' entries.
async fn information_command(
    standard: &mut Standard<'static>,
    options: cli::Information<'_>,
) -> Result<(), String> {
    let vfs = standard.context.virtual_file_system;
    let task = standard
        .context
        .task_manager
        .get_current_task_identifier()
        .await;
    let (name, version) = options.name_and_version();
    let manifest = install::installed_manifest(vfs, task, name).await?;
    let blocks = match manifest {
        Some(manifest) if !options.queries_repositories() => {
            let origin = repository::origin(vfs, task, name).await?;
            alloc::vec![information::installed(&manifest, origin.as_ref())?]
        }
        installed => {
            let installed = installed.map(|manifest| manifest.version().to_string());
            let offers =
                repository::available(standard.context, task, name, version, options.repository)
                    .await?;
            let wanted = match version {
                Some(version) => format!("{name} {version}"),
                None => name.to_string(),
            };
            let (warnings, blocks) = information::offered(&offers, &wanted, installed.as_deref());
            for warning in warnings {
                write_error_line(standard, &warning).await;
            }
            blocks?
        }
    };
    for (position, lines) in blocks.iter().enumerate() {
        if position != 0 {
            write_line(standard, "").await?;
        }
        for line in lines {
            write_line(standard, line).await?;
        }
    }
    Ok(())
}

/// `package search`: names in the repositories' signed indexes.
async fn search_command(
    standard: &mut Standard<'static>,
    options: cli::Search<'_>,
) -> Result<(), String> {
    let task = standard
        .context
        .task_manager
        .get_current_task_identifier()
        .await;
    let mut found = false;
    // Whether an index was read. Without one, nothing is known about the packages.
    let mut read = false;
    for searched in
        repository::search(standard.context, task, options.query, options.repository).await?
    {
        let packages = match searched.packages {
            Ok(packages) => packages,
            Err(problem) => {
                write_error_line(
                    standard,
                    &format!(
                        "package: skipping repository {}: {problem}",
                        searched.repository
                    ),
                )
                .await;
                continue;
            }
        };
        read = true;
        for package in packages {
            found = true;
            let installed = match described_origin(standard, task, &package.name).await {
                Some(origin) => format!("\tinstalled {}", origin.version),
                None => String::new(),
            };
            write_line(
                standard,
                &format!(
                    "{}\t{}\t{}{installed}",
                    package.name, package.version, searched.repository
                ),
            )
            .await?;
        }
    }
    if read && !found {
        write_line(standard, "No package found.").await?;
    }
    Ok(())
}

/// Finish or undo the failed change of `name`. Return whether the change is
/// complete. An error stops the command, because the pending journal prevents
/// each other change.
#[cfg(any(feature = "package-updates", feature = "fleet"))]
async fn recover_change(session: &mut transaction::Session, name: &str) -> Result<bool, String> {
    // On a full file system, the recovery of the installer can fail. The
    // download is deleted now, so there is more space.
    let recovery = installation::recover(&mut session.storage, &transaction::LAYOUT).await;
    #[cfg(feature = "package-services")]
    services::recover(session).await;
    recovery
        .map(|recovery| install::completed(&recovery, name))
        .map_err(|problem| {
            format!("stopped after {name}, recovery failed: {problem}; run `sudo package recover`")
        })
}

/// `package list --upgradable`, or `package upgrade --all` with a session.
/// A failed package does not stop the others, but a failed recovery does.
#[cfg(feature = "package-updates")]
async fn updates_command(
    standard: &mut Standard<'static>,
    mut session: Option<&mut transaction::Session>,
) -> Result<(), String> {
    use repository::updates::{Repositories, Status};

    let vfs = standard.context.virtual_file_system;
    let manager = standard.context.task_manager;
    let task = manager.get_current_task_identifier().await;
    #[cfg(feature = "fleet")]
    let fleet = match fleet::list(vfs, task).await {
        Ok(list) => list,
        // Without the list, an upgrade can change a package of the fleet.
        Err(problem) if session.is_some() => return Err(problem),
        Err(problem) => {
            write_error_line(standard, &format!("package: warning: {problem}")).await;
            None
        }
    };
    let mut repositories = Repositories::default();
    let mut unfinished = None;
    let mut failures = 0;
    let mut changed = false;
    let mut stopped = None;
    for name in install::list(vfs, task).await? {
        if manager.termination_requested(task) {
            stopped = Some(format!("stopped on request before {name}"));
            break;
        }
        #[cfg(feature = "fleet")]
        if fleet::selects(&fleet, &name) {
            if session.is_some() {
                let line = format!("{name}: skipped, the fleet list selects its version");
                write_line(standard, &line).await?;
            }
            continue;
        }
        // Without the lock, another command can run at the same time.
        if session.is_none() && unfinished.is_none() {
            unfinished = transaction::unfinished(vfs, task).await?;
        }
        let context = standard.context;
        let change = session
            .as_deref_mut()
            .map(|session| (session, &mut *standard));
        let line = match repositories.update(context, task, &name, change).await {
            Ok(Status::Available(line) | Status::Upgraded(line)) => {
                changed = true;
                line
            }
            Ok(Status::Kept(line)) => {
                write_error_line(standard, &format!("package: warning: {line}")).await;
                continue;
            }
            Ok(_) if session.is_none() => continue,
            Ok(Status::NoRepository) => format!("{name}: skipped, no recorded repository"),
            Ok(Status::Current) => format!("{name}: up to date"),
            Err(problem) => {
                let recovered = match session.as_deref_mut() {
                    Some(session) => {
                        let recovered = recover_change(session, &name).await;
                        #[cfg(feature = "package-services")]
                        write_report(standard, session).await?;
                        recovered
                    }
                    None => Ok(false),
                };
                let upgraded = recovered.unwrap_or_else(|problem| {
                    stopped = Some(problem);
                    false
                });
                if !upgraded {
                    failures += 1;
                    write_error_line(standard, &format!("package: {name}: {problem}")).await;
                    if stopped.is_some() {
                        break;
                    }
                    continue;
                }
                changed = true;
                format!("Upgraded {name} (completed by a recovery)")
            }
        };
        #[cfg(feature = "package-services")]
        if let Some(session) = session.as_deref_mut() {
            write_report(standard, session).await?;
        }
        write_line(standard, &line).await?;
    }
    if session.is_none() && unfinished.is_none() {
        unfinished = transaction::unfinished(vfs, task).await?;
    }
    if let Some(line) = &unfinished {
        write_line(standard, line).await?;
    }
    if failures != 0 && stopped.is_none() {
        stopped = Some(format!("failed packages: {failures}"));
    }
    if let Some(problem) = stopped {
        standard.out().flush().await.map_err(|e| e.to_string())?;
        return Err(problem);
    }
    if !changed && unfinished.is_none() {
        write_line(standard, "No upgrades available.").await?;
    }
    Ok(())
}

/// Refuse `--allow-downgrade` unless the user names one version of one package.
fn refused_downgrade(command: &cli::Command<'_>) -> bool {
    match *command {
        #[cfg(feature = "package-updates")]
        cli::Command::Upgrade {
            allow_downgrade: true,
            package,
            ..
        } => package.is_none_or(unnamed_version),
        #[cfg(not(feature = "package-updates"))]
        cli::Command::Upgrade {
            allow_downgrade: true,
            package,
            ..
        } => unnamed_version(package),
        _ => false,
    }
}

/// Whether `package` is a package name without a version.
fn unnamed_version(package: &str) -> bool {
    !package.contains(['/', '@'])
}

const fn upgrade_mode(allow_downgrade: bool) -> Mode {
    if allow_downgrade {
        Mode::UpgradeOrDowngrade
    } else {
        Mode::Upgrade
    }
}

/// Run a command that changes packages or repositories as root.
async fn change(
    standard: &mut Standard<'static>,
    command: cli::Command<'_>,
    #[cfg(feature = "stored-native-programs")] index: &'static dyn code_store::ImageIndex,
    #[cfg(feature = "fleet-report")] report: &mut Option<fleet::report::Report>,
) -> Result<(), String> {
    let vfs = standard.context.virtual_file_system;
    let task = standard
        .context
        .task_manager
        .get_current_task_identifier()
        .await;
    if let cli::Command::Repository(cli::RepositoryCommand { command }) = command {
        let _lock = transaction::lock()?;
        return repository_command(standard, command).await;
    }
    let session = transaction::begin(vfs, task).await;
    // A failed recovery stops each check, so the owner must see it.
    #[cfg(feature = "fleet-report")]
    if let (cli::Command::Fleet(_), Err(problem)) = (&command, &session) {
        let findings = fleet::report::Findings::stopped(problem);
        *report = fleet::report::prepare(standard.context, task, findings).await;
    }
    let mut session = session?;
    #[cfg(feature = "stored-native-programs")]
    {
        session.index = Some(index);
    }
    if let Some(line) = transaction::describe(&session.recovery) {
        write_line(standard, &line).await?;
    }
    #[cfg(feature = "package-services")]
    let recovered_services = !session.report.is_empty();
    #[cfg(not(feature = "package-services"))]
    let recovered_services = false;
    // Other commands only report this problem, so that a removal can free space.
    #[cfg(feature = "package-services")]
    let problem = matches!(command, cli::Command::Recover)
        .then(|| services::take_problem(&mut session))
        .flatten();
    #[cfg(feature = "package-services")]
    write_report(standard, &mut session).await?;
    match command {
        cli::Command::Install(options) => {
            install_command(standard, &mut session, options, Mode::Install).await
        }
        #[cfg(feature = "package-updates")]
        cli::Command::Upgrade {
            all: true, options, ..
        } => {
            if options.repository.is_some()
                || options.public_key.is_some()
                || options.allow_untrusted
                || options.registry_files.is_some()
            {
                return Err("--all does not accept repository or local archive options".into());
            }
            #[cfg(feature = "package-services")]
            if options.allow_services {
                return Err("--allow-services needs the name of one package".into());
            }
            updates_command(standard, Some(&mut session)).await
        }
        #[cfg(feature = "package-updates")]
        cli::Command::Upgrade {
            package,
            allow_downgrade,
            options,
            ..
        } => {
            let package = package.ok_or("missing package")?;
            install_command(
                standard,
                &mut session,
                cli::Install { package, options },
                upgrade_mode(allow_downgrade),
            )
            .await
        }
        #[cfg(not(feature = "package-updates"))]
        cli::Command::Upgrade {
            package,
            allow_downgrade,
            options,
        } => {
            install_command(
                standard,
                &mut session,
                cli::Install { package, options },
                upgrade_mode(allow_downgrade),
            )
            .await
        }
        cli::Command::Remove { name } => {
            #[cfg(feature = "fleet")]
            fleet::warn(standard, task, name, fleet::Change::Remove).await;
            // The removal deletes the origin, so it does not have to be valid.
            if let Err(problem) = repository::origin(vfs, task, name).await {
                write_error_line(standard, &format!("package: warning: {problem}")).await;
                session.storage.ignored_record = Some(transaction::LAYOUT.origin(name));
            }
            #[cfg(feature = "package-services")]
            services::prepare(&mut session.storage, name, "", &[]).await?;
            let removed = installation::remove(&mut session.storage, &transaction::LAYOUT, name)
                .await
                .map_err(|e| format!("cannot remove {name}: {e}"));
            // After a failure, the next recovery finishes or restores the services.
            #[cfg(feature = "package-services")]
            let finished = services::finish(&mut session.storage, name).await;
            let removed = removed?;
            #[cfg(feature = "package-services")]
            finished?;
            let version = removed
                .map(|origin| format!(" {}", origin.version))
                .unwrap_or_default();
            write_line(
                standard,
                &format!("Removed {name}{version}; its user data is kept."),
            )
            .await
        }
        #[cfg(feature = "package-rollback")]
        cli::Command::Rollback(options) => rollback_command(standard, &mut session, options).await,
        cli::Command::Recover => {
            let removed = session.recovery.removed.len();
            if session.recovery.transaction.is_none() && removed == 0 && !recovered_services {
                write_line(standard, "Nothing to recover.").await?;
            } else if removed != 0 {
                write_line(
                    standard,
                    &format!("Removed {removed} abandoned temporary entries."),
                )
                .await?;
            }
            #[cfg(feature = "package-services")]
            if let Some(problem) = problem {
                return Err(problem);
            }
            Ok(())
        }
        cli::Command::List { .. }
        | cli::Command::Info(_)
        | cli::Command::Search(_)
        | cli::Command::Repository(_) => Ok(()),
        #[cfg(feature = "fleet")]
        cli::Command::Fleet(_) => {
            let result = fleet::apply(standard, &mut session).await;
            #[cfg(feature = "fleet-report")]
            {
                let findings = core::mem::take(&mut session.findings);
                *report = fleet::report::prepare(standard.context, task, findings).await;
            }
            result
        }
    }
}

async fn run(
    standard: &mut Standard<'static>,
    arguments: &[String],
    #[cfg(feature = "code-store")] index: &'static dyn code_store::ImageIndex,
) -> Result<(), String> {
    let command = match cli::parse(arguments) {
        Ok(command) => command,
        Err(error) if error.is_help() || error.is_version() => {
            return write_line(standard, &error.to_string()).await;
        }
        Err(error) => return Err(error.to_string()),
    };
    if refused_downgrade(&command) {
        return Err(
            "--allow-downgrade needs one package with a version (name@version) or an archive"
                .into(),
        );
    }
    let vfs = standard.context.virtual_file_system;
    let task = standard
        .context
        .task_manager
        .get_current_task_identifier()
        .await;
    match command {
        cli::Command::List {
            #[cfg(feature = "package-updates")]
            upgradable,
        } => {
            #[cfg(feature = "package-updates")]
            if upgradable {
                updates_command(standard, None).await?;
                return standard.out().flush().await.map_err(|e| e.to_string());
            }
            let mut storage = transaction::VirtualStorage::new(vfs, task);
            let interrupted = storage.exists(transaction::JOURNAL).await?;
            #[cfg(feature = "package-services")]
            let interrupted = interrupted || !services::pending(&mut storage).await?.is_empty();
            if interrupted {
                write_error_line(
                    standard,
                    "package: an interrupted package operation is pending; run `sudo package recover`",
                )
                .await;
            }
            let withdrawn = repository::withdrawn(vfs, task).await?;
            // `package fleet status` reports an unusable list.
            #[cfg(feature = "fleet")]
            let fleet = fleet::list(vfs, task).await.unwrap_or_default();
            for name in install::list(vfs, task).await? {
                let origin = described_origin(standard, task, &name).await;
                for (repository, withdrawn) in &withdrawn {
                    if let Some(origin) = &origin
                        && origin.repository.as_ref() == Some(repository)
                        && withdrawn.name == name
                        && withdrawn.version == origin.version
                    {
                        let line = format!(
                            "package: warning: {name}: {repository} withdrew the installed version {}: {}",
                            withdrawn.version, withdrawn.reason
                        );
                        write_error_line(standard, &line).await;
                    }
                }
                let origin = match origin {
                    Some(origin) => format!(
                        "\t{}\t{}",
                        origin.version,
                        origin.repository.as_deref().unwrap_or("local")
                    ),
                    None => String::new(),
                };
                #[cfg(feature = "fleet")]
                let origin = if fleet::selects(&fleet, &name) {
                    origin + "\tfleet"
                } else {
                    origin
                };
                write_line(standard, &format!("{name}{origin}")).await?;
            }
        }
        cli::Command::Info(options) => information_command(standard, options).await?,
        cli::Command::Search(options) => search_command(standard, options).await?,
        cli::Command::Repository(cli::RepositoryCommand {
            command: cli::RepositoryOperation::List,
        }) => {
            repository_command(standard, cli::RepositoryOperation::List).await?;
        }
        #[cfg(feature = "fleet")]
        cli::Command::Fleet(cli::FleetCommand {
            command: cli::FleetOperation::Status,
        }) => fleet::status(standard, task).await?,
        command => {
            privilege::require_root(standard.context, task)?;
            #[cfg(feature = "fleet-report")]
            let mut report = None;
            let changed = change(
                standard,
                command,
                #[cfg(feature = "stored-native-programs")]
                index,
                #[cfg(feature = "fleet-report")]
                &mut report,
            )
            .await;
            // Also after a failure, which can leave a completed or recovered change.
            #[cfg(feature = "code-store")]
            let _ = code_store::reconcile(vfs, task, index).await;
            #[cfg(feature = "fleet-report")]
            if report.is_some() {
                // Show the result before the request, which can take some time.
                let _ = standard.out().flush().await;
                fleet::report::send(standard.context, task, report).await;
            }
            changed?;
        }
    }
    standard.out().flush().await.map_err(|e| e.to_string())?;
    Ok(())
}

/// The native command uses the Xila VFS exclusively, never the host OS.
///
/// With `code-store`, run it on the thread that owns the store.
pub async fn main(
    mut standard: Standard<'static>,
    arguments: Vec<String>,
    #[cfg(feature = "code-store")] index: &'static dyn code_store::ImageIndex,
) -> Result<(), NonZeroUsize> {
    let result = run(
        &mut standard,
        &arguments,
        #[cfg(feature = "code-store")]
        index,
    );
    if let Err(problem) = result.await {
        write_error_line(&mut standard, &format!("package: {problem}")).await;
        let _ = standard.error().flush().await;
        return Err(exit_status::exit_status(&problem));
    }
    Ok(())
}
