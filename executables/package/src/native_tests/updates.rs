use super::*;
use crate::repository::updates::{CheckError, Repositories, Status, count_upgrades};
use xila::task::signal::Signal;

const FIRST: &str = "example.xila.first";
const LAST: &str = "example.xila.ticker";
const CHECK: &[&str] = &["list", "--upgradable"];
const UPGRADE: &[&str] = &["upgrade", "--all"];

fn named<'a>(name: &'a str, version: &'a str, developer: &'a SigningKey) -> Fixture<'a> {
    Fixture {
        name,
        ..Fixture::native(version, developer)
    }
}

async fn installed(device: &Device, name: &str, version: &str) {
    let origin = repository::origin(device.vfs, device.task, name)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(origin.version, version);
    assert_eq!(origin.package_key, Some(pin(1, &signer(1))));
    let manifest = install::installed_manifest(device.vfs, device.task, name)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(manifest.version(), version);
}

async fn setup(names: &[&str]) -> (Device, Registry) {
    let mut device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let developer = signer(1);
    let initial: Vec<_> = names
        .iter()
        .map(|name| named(name, "1.0.0", &developer))
        .collect();
    registry.publish(&initial.iter().collect::<Vec<_>>());
    for name in names {
        package(&mut device.standard, &["install", name])
            .await
            .unwrap();
    }
    {
        let mut pages = registry.pages.lock().unwrap();
        pages.archive_requests = 0;
        pages.index_requests = 0;
    }
    (device, registry)
}

#[task::test]
async fn checks_metadata_only_then_upgrades_once() {
    let (mut device, mut registry) = setup(&[NAME]).await;
    package(&mut device.standard, CHECK).await.unwrap();
    package(&mut device.standard, UPGRADE).await.unwrap();
    let developer = signer(1);
    registry.publish(&[&Fixture::webassembly("1.1.0", &developer)]);
    package(&mut device.standard, CHECK).await.unwrap();
    installed(&device, NAME, "1.0.0").await;
    assert_eq!(registry.pages.lock().unwrap().archive_requests, 0);
    let repositories = repository::list(device.vfs, device.task).await.unwrap();
    assert_eq!(repositories[0].index_version, 1);
    package(&mut device.standard, UPGRADE).await.unwrap();
    installed(&device, NAME, "1.1.0").await;
    assert_eq!(registry.pages.lock().unwrap().archive_requests, 1);
    // The upgrade saves the accepted index version, so an older one is refused.
    let repositories = repository::list(device.vfs, device.task).await.unwrap();
    assert_eq!(repositories[0].index_version, 2);
}

/// The check writes nothing. The upgrade saves the new root although it
/// refuses the index.
#[task::test]
async fn an_upgrade_saves_a_new_root_with_an_expired_index() {
    let (mut device, mut registry) = setup(&[NAME]).await;
    registry.index_expires = 1_700_000_000;
    replace_the_root_key(&mut registry, &Fixture::native("2.0.0", &signer(1)));
    for (command, root_version) in [(CHECK, 1), (UPGRADE, 3)] {
        let problem = package(&mut device.standard, command).await.unwrap_err();
        assert_eq!(problem, "failed packages: 1");
        let repositories = repository::list(device.vfs, device.task).await.unwrap();
        assert_eq!(repositories[0].root_version, root_version);
        assert_eq!(repositories[0].index_version, 1);
    }
    installed(&device, NAME, "1.0.0").await;
}

#[task::test]
async fn counts_the_upgrades_without_a_change() {
    let (device, mut registry) = setup(&[FIRST, LAST]).await;
    let count = || count_upgrades(device.standard.context);
    assert_eq!(count().await, Ok(0));
    let developer = signer(1);
    registry.publish(&[
        &named(FIRST, "1.1.0", &developer),
        &named(LAST, "1.0.0", &developer),
    ]);
    assert_eq!(count().await, Ok(1));
    installed(&device, FIRST, "1.0.0").await;
    assert_eq!(registry.pages.lock().unwrap().archive_requests, 0);
    // Without an answer of the repository, the count is not "no upgrade".
    registry.pages.lock().unwrap().disconnect = Some(format!("/{INDEX_PATH}"));
    assert_eq!(count().await, Err(CheckError::NoConnection));
    registry.pages.lock().unwrap().disconnect = None;
    registry.index_expires = 1_700_000_000;
    registry.publish(&[&named(FIRST, "1.1.0", &developer)]);
    assert_eq!(count().await, Err(CheckError::Failed));
}

/// Check `name` as `package list --upgradable` does.
async fn check(device: &Device, name: &str) -> Result<Status, String> {
    Repositories::default()
        .update(device.standard.context, device.task, name, None)
        .await
}

#[task::test]
async fn refuses_another_key_before_the_download() {
    let (mut device, mut registry) = setup(&[NAME]).await;
    registry.publish(&[&Fixture::native("2.0.0", &signer(2))]);
    let problem = check(&device, NAME).await.err().unwrap();
    assert!(problem.contains("key"), "{problem}");
    for command in [CHECK, UPGRADE] {
        let problem = package(&mut device.standard, command).await.unwrap_err();
        assert_eq!(problem, "failed packages: 1");
        installed(&device, NAME, "1.0.0").await;
    }
    assert_eq!(registry.pages.lock().unwrap().archive_requests, 0);
}

#[task::test]
async fn keeps_a_package_without_a_newer_compatible_release() {
    let (device, mut registry) = setup(&[NAME, LAST]).await;
    let developer = signer(1);
    let running = install::running_xila_version();
    let mut incompatible = Fixture::native("2.0.0", &developer);
    incompatible.xila_version = XilaVersion::new(running.major, running.minor.wrapping_add(1));
    let older = Fixture::native("0.9.0", &developer);
    // An older release, a release for another Xila version, no release.
    for (step, offered) in [Some(older), Some(incompatible), None].iter().enumerate() {
        let version = format!("1.{}.0", step + 1);
        let last = named(LAST, &version, &developer);
        let releases: Vec<_> = offered.iter().chain([&last]).collect();
        registry.publish(&releases);
        let Ok(Status::Kept(warning)) = check(&device, NAME).await else {
            panic!("not kept");
        };
        assert!(
            warning.contains("no newer compatible release, 1.0.0"),
            "{warning}"
        );
        for command in [CHECK, UPGRADE] {
            let (succeeded, _, errors) = output(&device, command).await;
            assert!(succeeded, "{errors}");
            assert_eq!(errors, format!("package: warning: {warning}\n"));
        }
        installed(&device, NAME, "1.0.0").await;
        installed(&device, LAST, &version).await;
    }
    assert_eq!(registry.pages.lock().unwrap().archive_requests, 3);
}

/// One withdrawn package is not a failure, and the others get their upgrades.
#[task::test]
async fn keeps_a_withdrawn_package_and_upgrades_the_others() {
    let (device, mut registry) = setup(&[NAME, LAST]).await;
    let developer = signer(1);
    registry.withdrawn = alloc::vec![(NAME, "1.0.0")];
    registry.publish(&[
        &named(NAME, "1.0.0", &developer),
        &named(LAST, "1.1.0", &developer),
    ]);
    assert_eq!(count_upgrades(device.standard.context).await, Ok(1));
    for command in [CHECK, UPGRADE] {
        let (succeeded, _, errors) = output(&device, command).await;
        assert!(succeeded, "{errors}");
        assert!(
            errors.ends_with("1.0.0 stays installed, but it is withdrawn: unsafe parser\n"),
            "{errors}"
        );
    }
    installed(&device, NAME, "1.0.0").await;
    installed(&device, LAST, "1.1.0").await;
}

/// `FIRST` and `LAST` from the repository `xila`, `NAME` from `other`.
async fn setup_two_repositories() -> (Device, Registry, Registry) {
    let (mut device, registry) = setup(&[FIRST, LAST]).await;
    let mut other =
        Registry::configure(&device, registry.pages, "other", "https://other.example").await;
    other.publish(&[&named(NAME, "1.0.0", &signer(1))]);
    let install = ["install", NAME, "--repository", "other"];
    package(&mut device.standard, &install).await.unwrap();
    (device, registry, other)
}

#[task::test]
async fn uses_the_index_of_the_recorded_repository() {
    let (mut device, mut registry, mut other) = setup_two_repositories().await;
    let developer = signer(1);
    // The names sort as `xila`, `other`, `xila`. The registry `xila` also
    // offers the package of `other`, in a higher version.
    registry.publish(&[
        &named(FIRST, "1.1.0", &developer),
        &named(NAME, "3.0.0", &developer),
        &named(LAST, "1.1.0", &developer),
    ]);
    other.publish(&[&named(NAME, "2.0.0", &developer)]);
    package(&mut device.standard, UPGRADE).await.unwrap();
    installed(&device, FIRST, "1.1.0").await;
    installed(&device, NAME, "2.0.0").await;
    installed(&device, LAST, "1.1.0").await;
}

#[task::test]
async fn does_not_contact_an_unreachable_repository_again() {
    let (mut device, mut registry, mut other) = setup_two_repositories().await;
    let developer = signer(1);
    registry.publish(&[
        &named(FIRST, "1.1.0", &developer),
        &named(LAST, "1.1.0", &developer),
    ]);
    other.publish(&[&named(NAME, "2.0.0", &developer)]);
    let entry = xila_package_manager::trust::entry_path(FIRST, "1.1.0");
    // The requests of the failed repository: the root and its signature, the
    // index and its signature, the entry. A check of the other one needs six.
    for (path, requests) in [(ROOT_PATH, 1), (INDEX_PATH, 3)] {
        {
            let mut pages = registry.pages.lock().unwrap();
            pages.disconnect = Some(format!("/{path}"));
            pages.requests = 0;
        }
        let problem = package(&mut device.standard, CHECK).await.unwrap_err();
        assert_eq!(problem, "failed packages: 2");
        assert_eq!(registry.pages.lock().unwrap().requests, requests + 6);
    }
    // A failed entry does not stop the check of the other packages.
    registry.pages.lock().unwrap().disconnect = Some(format!("/{entry}"));
    let problem = package(&mut device.standard, CHECK).await.unwrap_err();
    assert_eq!(problem, "failed packages: 1");
    registry.pages.lock().unwrap().disconnect = Some(format!("/{INDEX_PATH}"));
    assert!(package(&mut device.standard, UPGRADE).await.is_err());
    installed(&device, FIRST, "1.0.0").await;
    installed(&device, NAME, "2.0.0").await;
    installed(&device, LAST, "1.0.0").await;
}

#[task::test]
async fn stops_between_two_packages_on_a_shutdown_request() {
    let (mut device, mut registry) = setup(&[FIRST, LAST]).await;
    let developer = signer(1);
    registry.publish(&[
        &named(FIRST, "1.1.0", &developer),
        &named(LAST, "1.1.0", &developer),
    ]);
    let manager = device.standard.context.task_manager;
    manager
        .send_signal(device.task, Signal::Termination)
        .unwrap();
    for command in [CHECK, UPGRADE] {
        let problem = package(&mut device.standard, command).await.unwrap_err();
        assert!(problem.contains(FIRST), "{problem}");
    }
    assert_eq!(registry.pages.lock().unwrap().index_requests, 0);
    manager.pop_signal(device.task).unwrap();
    // The request arrives during the first download.
    registry.pages.lock().unwrap().terminate = Some((manager, device.task));
    let problem = package(&mut device.standard, UPGRADE).await.unwrap_err();
    assert!(problem.contains(LAST), "{problem}");
    installed(&device, FIRST, "1.1.0").await;
    installed(&device, LAST, "1.0.0").await;
}

#[task::test]
async fn names_a_package_with_an_unfinished_operation() {
    let (mut device, mut registry) = setup(&[NAME]).await;
    registry.publish(&[&Fixture::native("1.1.0", &signer(1))]);
    transaction::FAILED_ORIGIN_WRITES.store(usize::MAX, Ordering::Release);
    assert!(package(&mut device.standard, UPGRADE).await.is_err());
    transaction::FAILED_ORIGIN_WRITES.store(0, Ordering::Release);
    let line = transaction::unfinished(device.vfs, device.task).await;
    let line = line.unwrap().unwrap();
    assert!(line.starts_with(NAME), "{line}");
    // The origin record still names 1.0.0, so the check finds no upgrade.
    registry.publish(&[&Fixture::native("1.0.0", &signer(1))]);
    let (_, output, _) = output(&device, CHECK).await;
    assert!(output.contains(&line), "{output}");
    assert!(!output.contains("No upgrades available."), "{output}");
}

#[task::test]
async fn names_each_package_before_its_download() {
    let (device, mut registry) = setup(&[FIRST, LAST]).await;
    let developer = signer(1);
    registry.publish(&[
        &named(FIRST, "1.1.0", &developer),
        &named(LAST, "1.2.0", &developer),
    ]);
    // The line of a package is also there when its download fails.
    registry.pages.lock().unwrap().disconnect = Some(format!("/archives/{FIRST}/1.1.0.xpk"));
    let (succeeded, text, _) = output(&device, UPGRADE).await;
    assert!(!succeeded);
    let lines: Vec<&str> = text.lines().collect();
    let expected = [
        format!("Downloading {FIRST} 1.1.0..."),
        format!("Downloading {LAST} 1.2.0..."),
        format!("Upgraded {LAST} from 1.0.0 to 1.2.0"),
    ];
    assert_eq!(lines, expected, "{text}");
}

#[task::test]
async fn a_disconnected_download_does_not_stop_later_upgrades() {
    let (mut device, mut registry) = setup(&[FIRST, NAME, LAST]).await;
    let developer = signer(1);
    registry.publish(&[
        &named(FIRST, "1.1.0", &developer),
        &named(NAME, "1.2.0", &developer),
        &named(LAST, "1.3.0", &developer),
    ]);
    registry.pages.lock().unwrap().disconnect = Some(format!("/archives/{NAME}/1.2.0.xpk"));
    assert!(package(&mut device.standard, UPGRADE).await.is_err());
    installed(&device, FIRST, "1.1.0").await;
    installed(&device, NAME, "1.0.0").await;
    installed(&device, LAST, "1.3.0").await;
    package(&mut device.standard, UPGRADE).await.unwrap();
    installed(&device, NAME, "1.2.0").await;
    assert_eq!(registry.pages.lock().unwrap().archive_requests, 4);
}

#[task::test]
async fn a_full_file_system_leaves_the_old_bundle_and_releases_staging_space() {
    let (device, mut registry) = setup(&[NAME, LAST]).await;
    let developer = signer(1);
    // Reserve enough of the 512 KiB disk that the archive and extracted payload
    // cannot coexist. Remove the reservation before retrying the same upgrade.
    let reservation = "/temporary/space-reservation";
    write(
        device.vfs,
        device.task,
        reservation,
        &alloc::vec![0; 288 * 1024],
    )
    .await;
    let bytes = alloc::vec![0x55; 128 * 1024];
    let mut large = Fixture::native("2.0.0", &developer);
    large.program_bytes = &bytes;
    registry.publish(&[&large, &named(LAST, "2.0.0", &developer)]);
    let (succeeded, _, errors) = output(&device, UPGRADE).await;
    assert!(!succeeded, "{errors}");
    let prefix = format!("package: {NAME}: ");
    let no_space = xila::io_error::Kind::NoSpace.to_string();
    assert!(
        errors
            .lines()
            .any(|line| line.starts_with(&prefix) && line.contains(&no_space)),
        "Expected a space error for {NAME}, got {errors:?}"
    );
    installed(&device, NAME, "1.0.0").await;
    installed(&device, LAST, "2.0.0").await;
    let mut storage = transaction::VirtualStorage::new(device.vfs, device.task);
    assert!(!storage.exists(transaction::JOURNAL).await.unwrap());
    let entries = storage.list(install::INSTALLED_ROOT).await.unwrap();
    assert_eq!(entries.len(), 2);

    device.vfs.remove(device.task, reservation).await.unwrap();
    let (succeeded, _, errors) = output(&device, UPGRADE).await;
    assert!(succeeded, "{errors}");
    assert!(errors.is_empty(), "{errors}");
    installed(&device, NAME, "2.0.0").await;
    installed(&device, LAST, "2.0.0").await;
}

#[task::test]
async fn upgrades_several_packages_from_one_authenticated_index() {
    let (mut device, mut registry) = setup(&[FIRST, LAST]).await;
    let developer = signer(1);
    registry.publish(&[
        &named(FIRST, "1.1.0", &developer),
        &named(LAST, "1.2.0", &developer),
    ]);
    package(&mut device.standard, CHECK).await.unwrap();
    assert_eq!(registry.pages.lock().unwrap().index_requests, 1);
    assert_eq!(registry.pages.lock().unwrap().archive_requests, 0);
    package(&mut device.standard, UPGRADE).await.unwrap();
    installed(&device, FIRST, "1.1.0").await;
    installed(&device, LAST, "1.2.0").await;
    let pages = registry.pages.lock().unwrap();
    assert_eq!(pages.index_requests, 2);
    assert_eq!(pages.archive_requests, 2);
}

#[task::test]
async fn skips_local_packages_and_refuses_overrides() {
    let mut device = Device::new().await;
    let archive = Fixture::native("1.0.0", &signer(1)).archive();
    device.install("install", &archive, KEY_PATH).await.unwrap();
    package(&mut device.standard, CHECK).await.unwrap();
    package(&mut device.standard, UPGRADE).await.unwrap();
    for options in [
        &["--allow-untrusted"][..],
        &["--public-key", KEY_PATH],
        &["--repository", "xila"],
        &["--registry-files", "/temporary/registry"],
        &[NAME],
    ] {
        assert!(
            package(&mut device.standard, &[UPGRADE, options].concat())
                .await
                .is_err()
        );
    }
    installed(&device, NAME, "1.0.0").await;
}

#[task::test]
async fn requires_the_installed_key_to_authorize_a_rotation() {
    let (mut device, mut registry) = setup(&[NAME]).await;
    let (previous, next, other) = (signer(1), signer(2), signer(3));
    let mut release = Fixture::native("2.0.0", &next);
    release.previous = Some(&other);
    registry.publish(&[&release]);
    assert!(package(&mut device.standard, CHECK).await.is_err());
    assert!(package(&mut device.standard, UPGRADE).await.is_err());
    installed(&device, NAME, "1.0.0").await;
    release.previous = Some(&previous);
    registry.publish(&[&release]);
    package(&mut device.standard, CHECK).await.unwrap();
    assert_eq!(registry.pages.lock().unwrap().archive_requests, 0);
    package(&mut device.standard, UPGRADE).await.unwrap();
    let origin = repository::origin(device.vfs, device.task, NAME)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(origin.version, "2.0.0");
    assert_eq!(origin.package_key, Some(pin(2, &next)));
}

#[task::test]
async fn an_upgrade_accepts_at_most_32_rotations() {
    let (device, mut registry) = setup(&[NAME]).await;
    let next = signer(2);
    let release = Fixture::native("2.0.0", &next);
    // With 32 rotations, the first record is requested. With 33, none is.
    for (generation, expected) in [(33, "/2.json"), (34, "rejected")] {
        registry.key_generation = generation;
        registry.publish(&[&release]);
        let (succeeded, _, errors) = output(&device, UPGRADE).await;
        assert!(!succeeded && errors.contains(expected), "{errors}");
        assert_eq!(registry.pages.lock().unwrap().archive_requests, 0);
        installed(&device, NAME, "1.0.0").await;
    }
}

/// The first failure is in the activation. The recovery of the installer then
/// completes it, or fails too and leaves it to the recovery of the command.
#[task::test]
async fn reports_an_upgrade_that_a_recovery_completes() {
    let (mut device, mut registry) = setup(&[FIRST, LAST]).await;
    let developer = signer(1);
    for (failed_writes, version) in [(1, "1.1.0"), (2, "1.2.0")] {
        registry.publish(&[
            &named(FIRST, version, &developer),
            &named(LAST, version, &developer),
        ]);
        transaction::FAILED_ORIGIN_WRITES.store(failed_writes, Ordering::Release);
        package(&mut device.standard, UPGRADE).await.unwrap();
        installed(&device, FIRST, version).await;
        installed(&device, LAST, version).await;
    }
}

#[task::test]
async fn a_failed_recovery_stops_the_command() {
    let (mut device, mut registry) = setup(&[FIRST, NAME, LAST]).await;
    let developer = signer(1);
    registry.publish(&[
        &named(FIRST, "1.1.0", &developer),
        &named(NAME, "1.1.0", &developer),
        &named(LAST, "1.1.0", &developer),
    ]);
    transaction::FAILED_ORIGIN_WRITES.store(usize::MAX, Ordering::Release);
    let problem = package(&mut device.standard, UPGRADE).await.unwrap_err();
    assert!(problem.contains("recovery failed"), "{problem}");
    assert_eq!(registry.pages.lock().unwrap().archive_requests, 1);
    installed(&device, NAME, "1.0.0").await;
    installed(&device, LAST, "1.0.0").await;

    transaction::FAILED_ORIGIN_WRITES.store(0, Ordering::Release);
    package(&mut device.standard, &["recover"]).await.unwrap();
    installed(&device, FIRST, "1.1.0").await;
    package(&mut device.standard, UPGRADE).await.unwrap();
    installed(&device, LAST, "1.1.0").await;
}
