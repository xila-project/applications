use super::*;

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
}

#[task::test]
async fn refuses_another_key_and_a_downgrade_before_download() {
    let (mut device, mut registry) = setup(&[NAME]).await;
    for (version, key, reason) in [("2.0.0", 2, "key"), ("0.9.0", 1, "newer")] {
        registry.publish(&[&Fixture::native(version, &signer(key))]);
        let problem =
            repository::updates::update(device.vfs, device.task, NAME, None, &mut None).await;
        let problem = problem.err().unwrap();
        assert!(problem.contains(reason), "{problem}");
        for command in [CHECK, UPGRADE] {
            assert!(package(&mut device.standard, command).await.is_err());
            installed(&device, NAME, "1.0.0").await;
        }
    }
    assert_eq!(registry.pages.lock().unwrap().archive_requests, 0);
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
    let (mut device, mut registry) = setup(&[NAME, LAST]).await;
    let developer = signer(1);
    // The test device has 512 KiB. It can hold the download or the extracted
    // payload, but it cannot hold both at the same time.
    let bytes = alloc::vec![0x55; 300 * 1024];
    let mut large = Fixture::native("2.0.0", &developer);
    large.program_bytes = &bytes;
    registry.publish(&[&large, &named(LAST, "2.0.0", &developer)]);
    assert!(package(&mut device.standard, UPGRADE).await.is_err());
    installed(&device, NAME, "1.0.0").await;
    installed(&device, LAST, "2.0.0").await;
    let mut storage = transaction::VirtualStorage::new(device.vfs, device.task);
    assert!(!storage.exists(transaction::JOURNAL).await.unwrap());
    assert_eq!(
        storage.list(install::INSTALLED_ROOT).await.unwrap().len(),
        2
    );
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
