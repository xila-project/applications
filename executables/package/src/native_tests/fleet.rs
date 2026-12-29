//! A fleet source on the test server, and the commands of a device of the fleet.
#[cfg(feature = "fleet-report")]
pub(super) mod report;

use super::*;
use crate::fleet::{CONFIGURATION, CREDENTIAL, LIST, configuration, saved_list};
use xila_package_manifest::{
    FLEET_FORMAT_VERSION, FLEET_KEY_ROTATION_DOMAIN, FLEET_LIST_DOMAIN, FLEET_LIST_FORMAT_VERSION,
    FleetConfiguration, FleetList, FleetPackage, FleetRegistry, encode_fleet_configuration,
    encode_fleet_list, encode_public_key,
};

mod power_cuts;

const SOURCE: &str = "https://fleet.example";
const FLEET: &str = "com.example.greenhouses";
const LIST_PATH: &str = "/1/north.list";
const STATUS: &[&str] = &["fleet", "status"];
const APPLY: &[&str] = &["fleet", "apply"];
const FIRST: &str = "example.xila.first";
const LAST: &str = "example.xila.last";

/// The list of the group `north`. The key of generation `n` is `signer(20 + n)`.
pub(super) fn list(version: u64, packages: &[&Fixture<'_>]) -> FleetList {
    let packages: Vec<_> = packages
        .iter()
        .map(|fixture| FleetPackage {
            name: fixture.name.into(),
            version: fixture.version.into(),
            archive_sha256: describe("archive", &fixture.archive()).sha256,
        })
        .collect();
    let registries = if packages.is_empty() {
        Vec::new()
    } else {
        alloc::vec![FleetRegistry {
            url: REGISTRY.into(),
            packages,
        }]
    };
    FleetList {
        format_version: FLEET_LIST_FORMAT_VERSION,
        fleet: FLEET.into(),
        group: "north".into(),
        key_generation: 1,
        version,
        registries,
        remove: Vec::new(),
    }
}

fn fleet_key(generation: u32) -> SigningKey {
    signer(20 + generation as u8)
}

/// The file that the owner publishes for `list`.
fn file(list: &FleetList) -> Vec<u8> {
    let document = encode_fleet_list(list).unwrap();
    let key = fleet_key(list.key_generation);
    let mut file = sign(&key, FLEET_LIST_DOMAIN, document.as_bytes());
    file.extend_from_slice(document.as_bytes());
    file
}

pub(super) fn publish(registry: &Registry, list: &FleetList) {
    let mut pages = registry.pages.lock().unwrap();
    pages
        .files
        .insert(format!("{SOURCE}{LIST_PATH}"), file(list));
}

async fn read(device: &Device, path: &str) -> Option<Vec<u8>> {
    repository::read_file(device.vfs, device.task, path, 8192)
        .await
        .unwrap()
}

/// Copy the files that `xila-package fleet device` writes for a device of the
/// group `north`, with `saved` as its first list.
async fn enrol(device: &Device, saved: &FleetList, approved: bool) {
    let fleet = FleetConfiguration {
        format_version: FLEET_FORMAT_VERSION,
        address: SOURCE.into(),
        fleet: FLEET.into(),
        group: "north".into(),
        key: pin(saved.key_generation, &fleet_key(saved.key_generation)),
        allow_services: approved,
        restart: approved,
    };
    let text = encode_fleet_configuration(&fleet).unwrap();
    write(device.vfs, device.task, LIST, &file(saved)).await;
    write(device.vfs, device.task, CONFIGURATION, text.as_bytes()).await;
}

#[task::test]
async fn a_running_device_enters_a_fleet_with_the_copied_files() {
    let mut device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let (_, text, _) = output(&device, STATUS).await;
    assert_eq!(text, "This device is in no fleet.\n");
    let developer = signer(1);
    let release = Fixture::native("1.0.0", &developer);
    registry.publish(&[&release]);
    enrol(&device, &list(7, &[&release]), false).await;

    let (succeeded, text, _) = output(&device, STATUS).await;
    assert!(succeeded);
    assert!(text.contains("List version 7\n"), "{text}");
    assert!(
        text.contains(&format!("{NAME}\t1.0.0\tpending\n")),
        "{text}"
    );
    assert_eq!(registry.pages.lock().unwrap().requests, 0);

    // The copied list is already the limit for the first check.
    publish(&registry, &list(6, &[]));
    let problem = package(&mut device.standard, APPLY).await.unwrap_err();
    assert!(problem.contains("rejected"), "{problem}");
    publish(&registry, &list(8, &[&release]));
    package(&mut device.standard, APPLY).await.unwrap();
    assert_eq!(saved_version(&device).await, 8);
    assert_eq!(version(&device, NAME).await.as_deref(), Some("1.0.0"));

    let path = Path::from_str(CONFIGURATION);
    device.vfs.remove(device.task, path).await.unwrap();
    let (_, text, _) = output(&device, STATUS).await;
    assert_eq!(text, "This device is in no fleet.\n");
}

#[task::test]
async fn a_list_of_another_fleet_or_group_is_refused() {
    let mut device = Device::new().await;
    let registry = Registry::mount(&device).await;
    let valid = list(1, &[]);
    let other_group = FleetList {
        group: "south".into(),
        ..valid.clone()
    };
    let other_fleet = FleetList {
        fleet: "com.example.other".into(),
        ..valid.clone()
    };
    publish(&registry, &valid);
    for copied in [&other_group, &other_fleet] {
        enrol(&device, copied, false).await;
        for command in [APPLY, STATUS] {
            let problem = package(&mut device.standard, command).await.unwrap_err();
            assert!(problem.contains("for another fleet, group"), "{problem}");
        }
        assert_eq!(read(&device, LIST).await, Some(file(copied)));
    }
    assert_eq!(registry.pages.lock().unwrap().requests, 0);

    enrol(&device, &valid, false).await;
    for published in [&other_group, &other_fleet] {
        publish(&registry, published);
        let problem = package(&mut device.standard, APPLY).await.unwrap_err();
        assert!(problem.contains("rejected"), "{problem}");
        assert_eq!(read(&device, LIST).await, Some(file(&valid)));
    }
}

#[task::test]
async fn the_credential_stays_with_the_fleet_source() {
    let (mut device, mut registry) = member(false).await;
    let developer = signer(1);
    let release = Fixture::native("1.0.0", &developer);
    registry.publish(&[&release]);
    publish(&registry, &list(2, &[&release]));
    write(device.vfs, device.task, CREDENTIAL, b"Bearer secret\n").await;
    registry.pages.lock().unwrap().requests = 0;
    package(&mut device.standard, APPLY).await.unwrap();
    assert_eq!(version(&device, NAME).await.as_deref(), Some("1.0.0"));
    {
        let pages = registry.pages.lock().unwrap();
        // The registry got requests for the package, without the credential.
        assert_eq!((pages.index_requests, pages.archive_requests), (1, 1));
        let expected = (format!("{SOURCE}{LIST_PATH}"), "Bearer secret".into());
        assert_eq!(pages.authorized, [expected]);
    }
    let (_, text, _) = output(&device, STATUS).await;
    assert!(!text.contains("secret"));

    // A redirect could send the credential to another server.
    publish(&registry, &list(3, &[]));
    registry.pages.lock().unwrap().redirected = Some((
        LIST_PATH,
        b"HTTP/1.1 302 Found\r\nLocation: https://other.example/\r\n\r\n",
    ));
    let problem = package(&mut device.standard, APPLY).await.unwrap_err();
    assert!(problem.contains("refusing the redirect"), "{problem}");
    assert!(!problem.contains("secret"));
    write(device.vfs, device.task, CREDENTIAL, b"a\r\nHost: b").await;
    let problem = package(&mut device.standard, APPLY).await.unwrap_err();
    assert!(problem.contains("no valid header value"), "{problem}");
    assert_eq!(saved_version(&device).await, 2);
}

#[task::test]
async fn a_damaged_fleet_file_is_reported() {
    let mut device = Device::new().await;
    write(device.vfs, device.task, CONFIGURATION, b"{}").await;
    for command in [APPLY, STATUS] {
        let problem = package(&mut device.standard, command).await.unwrap_err();
        assert!(problem.contains("fleet.json is damaged"), "{problem}");
    }
}

fn named<'a>(name: &'a str, version: &'a str, developer: &'a SigningKey) -> Fixture<'a> {
    Fixture {
        name,
        ..Fixture::native(version, developer)
    }
}

/// A device of the fleet, with the empty list 1. `approved` permits services and
/// restarts.
pub(super) async fn member(approved: bool) -> (Device, Registry) {
    let device = Device::new().await;
    let registry = Registry::mount(&device).await;
    publish(&registry, &list(1, &[]));
    enrol(&device, &list(1, &[]), approved).await;
    (device, registry)
}

async fn version(device: &Device, name: &str) -> Option<String> {
    let origin = repository::origin(device.vfs, device.task, name).await;
    origin.unwrap().map(|origin| origin.version)
}

async fn saved_version(device: &Device) -> u64 {
    let fleet = configuration(device.vfs, device.task).await.unwrap();
    let list = saved_list(device.vfs, device.task, &fleet.unwrap()).await;
    list.unwrap().version
}

#[task::test]
async fn one_list_installs_upgrades_and_returns_to_an_older_version() {
    let (mut device, mut registry) = member(false).await;
    let developer = signer(1);
    let old = named(FIRST, "1.0.0", &developer);
    let new = named(FIRST, "2.0.0", &developer);
    let last = named(LAST, "1.0.0", &developer);
    registry.publish(&[&old, &new, &last]);
    for (number, first) in [(2, &old), (3, &new), (4, &old)] {
        publish(&registry, &list(number, &[first, &last]));
        package(&mut device.standard, APPLY).await.unwrap();
        assert_eq!(
            version(&device, FIRST).await.as_deref(),
            Some(first.version)
        );
        assert_eq!(version(&device, LAST).await.as_deref(), Some("1.0.0"));
        assert_eq!(saved_version(&device).await, number);
    }
    assert_eq!(registry.pages.lock().unwrap().archive_requests, 4);

    // A check without a change is one request, and it does not replace the
    // file: a new file would have the default permissions.
    let marked = Permissions::from_octal(0o600).unwrap();
    device
        .vfs
        .set_permissions(device.task, Path::from_str(LIST), marked)
        .await
        .unwrap();
    registry.pages.lock().unwrap().requests = 0;
    let (succeeded, text, _) = output(&device, APPLY).await;
    assert!(succeeded);
    assert_eq!(text, "Fleet list version 4: no change.\n");
    assert_eq!(registry.pages.lock().unwrap().requests, 1);
    let statistics = device.vfs.get_statistics(&Path::from_str(LIST)).await;
    assert_eq!(statistics.unwrap().permissions, marked);
}

#[task::test]
async fn a_package_that_the_device_refuses_does_not_stop_the_others() {
    let (mut device, mut registry) = member(false).await;
    let developer = signer(1);
    let foreign = Fixture {
        target: "riscv64gc-unknown-linux-gnu",
        ..named("example.xila.foreign", "1.0.0", &developer)
    };
    let changed = named("example.xila.changed", "1.0.0", &developer);
    let unlisted = named("example.xila.unlisted", "1.0.0", &developer);
    let local = Fixture::native("2.0.0", &developer);
    let last = named(LAST, "1.0.0", &developer);
    registry.publish(&[&foreign, &changed, &local, &last]);
    let archive = Fixture::native("1.0.0", &developer).archive();
    device.install("install", &archive, KEY_PATH).await.unwrap();

    let mut wanted = list(2, &[&foreign, &changed, &unlisted, &local, &last]);
    wanted.registries[0].packages[1].archive_sha256 = "0".repeat(64);
    // The device has no repository with this address.
    let mut unknown = list(2, &[&named(FIRST, "1.0.0", &developer)]).registries;
    unknown[0].url = "https://unknown.example".into();
    wanted.registries.insert(0, unknown.remove(0));
    publish(&registry, &wanted);
    #[cfg(feature = "fleet-report")]
    report::receive(&device, &registry).await;

    let (succeeded, text, errors) = output(&device, APPLY).await;
    assert!(!succeeded);
    assert_eq!(
        text,
        format!("Downloading {LAST} 1.0.0...\nInstalled {LAST} 1.0.0\n")
    );
    for expected in [
        "example.xila.first: no repository has the address",
        "example.xila.foreign: example.xila.foreign 1.0.0 not found for",
        "example.xila.changed: archive rejected: it is not the pinned one",
        "example.xila.unlisted: example.xila.unlisted 1.0.0 not found for",
        "example.xila.native: example.xila.native was installed from a local archive",
        "failed packages: 5",
    ] {
        assert!(errors.contains(expected), "{expected}: {errors}");
    }
    #[cfg(feature = "fleet-report")]
    {
        let report = report::last(&registry).unwrap();
        let words = [
            "registry-unknown",
            "not-listed",
            "verification-failed",
            "not-listed",
            "other-source",
        ];
        assert_eq!(report::reasons(&report), words);
        assert_eq!(report.packages[4].version, "1.0.0");
        assert_eq!(report.result, "incomplete");
    }
    let requests = {
        let pages = registry.pages.lock().unwrap();
        (pages.archive_requests, pages.index_requests)
    };
    // Each package reads the index, except the two that need no registry.
    assert_eq!(requests, (1, 4));
    assert_eq!(version(&device, NAME).await.as_deref(), Some("1.0.0"));
}

#[task::test]
async fn a_refused_archive_keeps_the_installed_version() {
    let (mut device, mut registry) = member(false).await;
    let developer = signer(1);
    let old = Fixture::native("1.0.0", &developer);
    let new = Fixture::native("1.1.0", &developer);
    registry.publish(&[&old, &new]);
    publish(&registry, &list(2, &[&old]));
    package(&mut device.standard, APPLY).await.unwrap();
    publish(&registry, &list(3, &[&new]));
    let url = format!("{REGISTRY}/archives/{NAME}/1.1.0.xpk");
    let mut archive = new.archive();
    let middle = archive.len() / 2;
    archive[middle] ^= 1;
    let correct = {
        let mut pages = registry.pages.lock().unwrap();
        pages.files.insert(url.clone(), archive).unwrap()
    };
    let (succeeded, _, errors) = output(&device, APPLY).await;
    assert!(!succeeded);
    assert!(errors.contains("its size or SHA-256"), "{errors}");
    assert_eq!(device.installed_version().await.as_deref(), Some("1.0.0"));
    // The device keeps the new list, and the next check completes it.
    assert_eq!(saved_version(&device).await, 3);
    registry.pages.lock().unwrap().files.insert(url, correct);
    package(&mut device.standard, APPLY).await.unwrap();
    assert_eq!(device.installed_version().await.as_deref(), Some("1.1.0"));
}

/// The first request to the registry has no answer.
#[task::test]
async fn a_registry_without_an_answer_is_contacted_one_time() {
    let (mut device, mut registry) = member(false).await;
    let developer = signer(1);
    let first = named(FIRST, "1.0.0", &developer);
    let last = named(LAST, "1.0.0", &developer);
    registry.publish(&[&first, &last]);
    publish(&registry, &list(2, &[&first, &last]));
    {
        let mut pages = registry.pages.lock().unwrap();
        pages.disconnect = Some(format!("/{ROOT_PATH}"));
        pages.requests = 0;
    }
    let (succeeded, _, errors) = output(&device, APPLY).await;
    assert!(!succeeded);
    let expected = format!("{LAST}: not checked, an earlier connection to {REGISTRY} failed");
    assert!(errors.contains(&expected), "{errors}");
    // The list, then the root.
    assert_eq!(registry.pages.lock().unwrap().requests, 2);
    package(&mut device.standard, APPLY).await.unwrap();
    assert_eq!(version(&device, LAST).await.as_deref(), Some("1.0.0"));
}

/// The two repositories can have different root keys.
#[task::test]
async fn two_repositories_with_one_address_are_refused() {
    let (mut device, mut registry) = member(false).await;
    Registry::configure(&device, registry.pages, "second", REGISTRY).await;
    let developer = signer(1);
    let release = Fixture::native("1.0.0", &developer);
    registry.publish(&[&release]);
    publish(&registry, &list(2, &[&release]));
    registry.pages.lock().unwrap().requests = 0;
    let (succeeded, _, errors) = output(&device, APPLY).await;
    assert!(!succeeded);
    assert!(errors.contains("several repositories have"), "{errors}");
    assert_eq!(registry.pages.lock().unwrap().requests, 1);
    package(&mut device.standard, &["repository", "remove", "second"])
        .await
        .unwrap();
    package(&mut device.standard, APPLY).await.unwrap();
}

#[task::test]
async fn a_termination_signal_stops_the_check_between_two_packages() {
    let (mut device, mut registry) = member(false).await;
    let developer = signer(1);
    let first = named(FIRST, "1.0.0", &developer);
    let last = named(LAST, "1.0.0", &developer);
    registry.publish(&[&first, &last]);
    publish(&registry, &list(2, &[&first, &last]));
    // The signal arrives during the first download.
    let manager = device.standard.context.task_manager;
    registry.pages.lock().unwrap().terminate = Some((manager, device.task));
    let problem = package(&mut device.standard, APPLY).await.unwrap_err();
    assert!(problem.contains(&format!("before {LAST}")), "{problem}");
    assert_eq!(version(&device, FIRST).await.as_deref(), Some("1.0.0"));
    assert_eq!(version(&device, LAST).await, None);
}

#[task::test]
async fn an_older_list_is_refused() {
    let (mut device, registry) = member(false).await;
    publish(&registry, &list(5, &[]));
    package(&mut device.standard, APPLY).await.unwrap();
    let other = FleetList {
        remove: alloc::vec![NAME.into()],
        ..list(5, &[])
    };
    for refused in [&list(4, &[]), &other] {
        publish(&registry, refused);
        let problem = package(&mut device.standard, APPLY).await.unwrap_err();
        assert!(problem.contains("rejected"), "{problem}");
        assert_eq!(read(&device, LIST).await, Some(file(&list(5, &[]))));
    }
    // Without a usable saved list, `status` fails, and the next check accepts
    // each list of the present key.
    write(device.vfs, device.task, LIST, b"damaged").await;
    for version in [4, 3] {
        package(&mut device.standard, STATUS).await.unwrap_err();
        publish(&registry, &list(version, &[]));
        package(&mut device.standard, APPLY).await.unwrap();
        assert_eq!(saved_version(&device).await, version);
        let path = Path::from_str(LIST);
        device.vfs.remove(device.task, path).await.unwrap();
    }
}

/// Publish the record that changes the fleet key to `generation`.
fn rotate(registry: &Registry, generation: u32) {
    let previous = fleet_key(generation - 1);
    let record = xila_package_manifest::encode_rotation(&Rotation {
        schema: Some(ROTATION_SCHEMA_URL.into()),
        format_version: ROTATION_FORMAT_VERSION,
        name: FLEET.into(),
        generation,
        previous_key: encode_public_key(&public_key(&previous)),
        new_key: encode_public_key(&public_key(&fleet_key(generation))),
    })
    .unwrap();
    let signature = sign(&previous, FLEET_KEY_ROTATION_DOMAIN, record.as_bytes());
    let url = format!("{SOURCE}/rotations/{generation}.json");
    let mut pages = registry.pages.lock().unwrap();
    pages
        .files
        .insert(format!("{url}{SIGNATURE_SUFFIX}"), signature);
    pages.files.insert(url, record.into_bytes());
}

#[task::test]
async fn a_device_follows_the_changes_of_the_fleet_key() {
    let (mut device, registry) = member(false).await;
    publish(&registry, &list(9, &[]));
    package(&mut device.standard, APPLY).await.unwrap();
    let key = async |device: &Device| {
        let fleet = configuration(device.vfs, device.task).await.unwrap();
        fleet.unwrap().key
    };
    let later = |version| FleetList {
        key_generation: 3,
        ..list(version, &[])
    };

    // Without a record, a list of another key is refused.
    publish(&registry, &later(1));
    let problem = package(&mut device.standard, APPLY).await.unwrap_err();
    assert!(problem.contains("rotations/2.json"), "{problem}");
    assert!(problem.contains("rejected"), "{problem}");
    // A record without a list of its key changes nothing.
    rotate(&registry, 2);
    package(&mut device.standard, APPLY).await.unwrap_err();
    assert_eq!(key(&device).await, pin(1, &fleet_key(1)));

    // The device was off during two changes. The version starts again.
    let previous_list = read(&device, LIST).await.unwrap();
    rotate(&registry, 3);
    package(&mut device.standard, APPLY).await.unwrap();
    assert_eq!(key(&device).await, pin(3, &fleet_key(3)));
    assert_eq!(saved_version(&device).await, 1);

    // A power cut between the two writes leaves the new key and the list of the
    // previous key.
    write(device.vfs, device.task, LIST, &previous_list).await;
    package(&mut device.standard, APPLY).await.unwrap();
    assert_eq!(read(&device, LIST).await, Some(file(&later(1))));
    // The previous key signs nothing any more.
    publish(&registry, &list(10, &[]));
    package(&mut device.standard, APPLY).await.unwrap_err();
    assert_eq!(saved_version(&device).await, 1);
}

#[task::test]
async fn one_check_follows_at_most_32_changes_of_the_fleet_key() {
    let (mut device, registry) = member(false).await;
    for generation in 2..=34 {
        rotate(&registry, generation);
    }
    // The limit starts again at the saved key.
    for (key_generation, accepted) in [(34, false), (33, true), (34, true)] {
        let list = FleetList {
            key_generation,
            ..list(1, &[])
        };
        publish(&registry, &list);
        let result = package(&mut device.standard, APPLY).await;
        assert_eq!(result.is_ok(), accepted, "{result:?}");
        if let Err(problem) = result {
            assert!(problem.contains("34.json rejected"), "{problem}");
        }
        let fleet = configuration(device.vfs, device.task).await.unwrap();
        let expected = if accepted { key_generation } else { 1 };
        assert_eq!(fleet.unwrap().key, pin(expected, &fleet_key(expected)));
    }
}

#[task::test]
async fn removals_run_only_when_no_installation_failed() {
    let (mut device, mut registry) = member(false).await;
    let developer = signer(1);
    let last = named(LAST, "1.0.0", &developer);
    registry.publish(&[&last]);
    // The owner names the package, so its source is not important.
    let archive = Fixture::native("1.0.0", &developer).archive();
    device.install("install", &archive, KEY_PATH).await.unwrap();

    let unlisted = named(FIRST, "1.0.0", &developer);
    for (number, first, installed) in [(2, &unlisted, Some("1.0.0")), (3, &last, None)] {
        let wanted = FleetList {
            remove: alloc::vec![NAME.into(), "example.xila.absent".into()],
            ..list(number, &[first])
        };
        publish(&registry, &wanted);
        let result = package(&mut device.standard, APPLY).await;
        assert_eq!(result.is_err(), installed.is_some());
        assert_eq!(version(&device, NAME).await.as_deref(), installed);
        let (_, text, _) = output(&device, STATUS).await;
        let pending = text.contains(&format!("{NAME}\tto remove"));
        assert_eq!(pending, installed.is_some(), "{text}");
    }

    let (_, text, _) = output(&device, &["list"]).await;
    assert_eq!(text, format!("{LAST}\t1.0.0\txila\tfleet\n"));
    let (_, _, errors) = output(&device, &["remove", LAST]).await;
    assert!(errors.contains("the next check restores"), "{errors}");
    assert_eq!(version(&device, LAST).await, None);
    package(&mut device.standard, APPLY).await.unwrap();
    assert_eq!(version(&device, LAST).await.as_deref(), Some("1.0.0"));

    // A person can install the removed package again until the next check.
    const ARCHIVE: &str = "/temporary/local.xpk";
    registry.publish(&[&last, &Fixture::native("1.0.0", &developer)]);
    write(device.vfs, device.task, ARCHIVE, &archive).await;
    let local = &["install", ARCHIVE, "--public-key", KEY_PATH];
    for words in [&["install", NAME][..], &["install", ARCHIVE], local] {
        let (succeeded, _, errors) = output(&device, words).await;
        assert!(succeeded, "{errors}");
        assert!(errors.contains("the next check removes it"), "{errors}");
        let (_, _, errors) = output(&device, &["remove", NAME]).await;
        assert!(!errors.contains("fleet list"), "{errors}");
        assert_eq!(version(&device, NAME).await, None);
    }
    output(&device, &["remove", LAST]).await;
    write(device.vfs, device.task, ARCHIVE, &last.archive()).await;
    let (succeeded, _, errors) = output(&device, local).await;
    assert!(succeeded, "{errors}");
    assert!(errors.contains("from a local archive"), "{errors}");
}

#[cfg(feature = "package-rollback")]
#[task::test]
async fn a_rollback_says_what_the_next_check_does() {
    let (mut device, mut registry) = member(false).await;
    let developer = signer(1);
    let old = named(FIRST, "1.0.0", &developer);
    let new = named(FIRST, "2.0.0", &developer);
    registry.publish(&[&old, &new]);
    for (number, release) in [(2, &old), (3, &new)] {
        publish(&registry, &list(number, &[release]));
        package(&mut device.standard, APPLY).await.unwrap();
    }
    let rollback = &["rollback", FIRST];
    let (succeeded, _, errors) = output(&device, rollback).await;
    assert!(succeeded, "{errors}");
    assert!(errors.contains("the next check restores"), "{errors}");
    assert_eq!(version(&device, FIRST).await.as_deref(), Some("1.0.0"));
    package(&mut device.standard, APPLY).await.unwrap();
    assert_eq!(version(&device, FIRST).await.as_deref(), Some("2.0.0"));

    let removal = FleetList {
        remove: alloc::vec![FIRST.into()],
        ..list(4, &[])
    };
    enrol(&device, &removal, false).await;
    let (succeeded, _, errors) = output(&device, rollback).await;
    assert!(succeeded, "{errors}");
    assert!(errors.contains("the next check removes it"), "{errors}");
}

#[cfg(feature = "package-updates")]
#[task::test]
async fn upgrade_all_keeps_the_versions_of_the_list() {
    let (mut device, mut registry) = member(false).await;
    let developer = signer(1);
    let first = named(FIRST, "1.0.0", &developer);
    let last = named(LAST, "1.0.0", &developer);
    registry.publish(&[&first, &last]);
    publish(&registry, &list(2, &[&first]));
    package(&mut device.standard, APPLY).await.unwrap();
    package(&mut device.standard, &["install", LAST])
        .await
        .unwrap();
    registry.publish(&[
        &first,
        &named(FIRST, "2.0.0", &developer),
        &named(LAST, "2.0.0", &developer),
    ]);
    let count = repository::updates::count_upgrades(device.standard.context).await;
    assert_eq!(count, Ok(1));
    let upgrade = &["upgrade", "--all"];
    let (succeeded, text, _) = output(&device, upgrade).await;
    assert!(succeeded);
    assert!(text.contains(&format!("{FIRST}: skipped")), "{text}");
    assert_eq!(version(&device, FIRST).await.as_deref(), Some("1.0.0"));
    assert_eq!(version(&device, LAST).await.as_deref(), Some("2.0.0"));
    // Without the list, the command could change a package of the fleet.
    write(device.vfs, device.task, LIST, b"damaged").await;
    package(&mut device.standard, upgrade).await.unwrap_err();
}

#[cfg(feature = "package-services")]
#[task::test]
async fn services_need_the_approval_of_the_fleet() {
    let developer = signer(1);
    let release = Fixture {
        services: &[("services/logger.json", r#"{"executable":"/logger"}"#)],
        ..Fixture::native("1.0.0", &developer)
    };
    for approved in [false, true] {
        let (mut device, mut registry) = member(approved).await;
        registry.publish(&[&release]);
        publish(&registry, &list(2, &[&release]));
        #[cfg(feature = "fleet-report")]
        report::receive(&device, &registry).await;
        let (succeeded, _, errors) = output(&device, APPLY).await;
        assert_eq!(succeeded, approved, "{errors}");
        #[cfg(feature = "fleet-report")]
        {
            let report = report::last(&registry).unwrap();
            let expected: (&str, &[&str]) = if approved {
                ("restart-needed", &[])
            } else {
                ("incomplete", &["services-refused"])
            };
            assert_eq!((&*report.result, &*report::reasons(&report)), expected);
        }
        if succeeded {
            let (_, text, _) = output(&device, STATUS).await;
            assert!(text.contains("restart-needed"), "{text}");
        } else {
            assert!(errors.contains("--allow-services"), "{errors}");
            assert_eq!(version(&device, NAME).await, None);
            // The task counts this refusal, because it repeats the download.
            let session = transaction::begin(device.vfs, device.task).await;
            let mut session = session.unwrap();
            let result = crate::fleet::apply(&mut device.standard, &mut session).await;
            assert!(result.is_err() && session.archive_read);
        }
    }
}

/// Root approved the services of the installed version, and the fleet does not
/// approve services.
#[cfg(feature = "package-services")]
#[task::test]
async fn an_upgrade_keeps_the_approval_of_the_same_services() {
    const LOGGER: (&str, &str) = ("services/logger.json", r#"{"executable":"/logger"}"#);
    const CLEANER: (&str, &str) = ("services/cleaner.json", r#"{"executable":"/cleaner"}"#);
    let (mut device, mut registry) = member(false).await;
    let developer = signer(1);
    let mut old = Fixture::native("1.0.0", &developer);
    let mut same = Fixture::native("1.1.0", &developer);
    let mut more = Fixture::native("1.2.0", &developer);
    old.services = &[LOGGER];
    same.services = &[LOGGER];
    more.services = &[CLEANER, LOGGER];
    registry.publish(&[&old, &same, &more]);
    let target = format!("{NAME}@1.0.0");
    let install = ["install", &target, "--allow-services"];
    package(&mut device.standard, &install).await.unwrap();
    publish(&registry, &list(2, &[&same]));
    package(&mut device.standard, APPLY).await.unwrap();
    assert_eq!(version(&device, NAME).await.as_deref(), Some("1.1.0"));
    // A new service and an older version need a new approval.
    for (number, refused) in [(3, &more), (4, &old)] {
        publish(&registry, &list(number, &[refused]));
        let (succeeded, _, errors) = output(&device, APPLY).await;
        assert!(!succeeded);
        assert!(errors.contains("--allow-services"), "{errors}");
        assert_eq!(version(&device, NAME).await.as_deref(), Some("1.1.0"));
    }
}

/// The task applies the list and stops at the termination signal, which the test
/// server sends with the archive.
#[task::test]
async fn the_task_applies_the_list_without_a_person() {
    let (device, mut registry) = member(true).await;
    let developer = signer(1);
    let release = Fixture::native("1.0.0", &developer);
    registry.publish(&[&release]);
    publish(&registry, &list(2, &[&release]));
    let context = device.standard.context;
    {
        let mut pages = registry.pages.lock().unwrap();
        // The first check has no connection.
        pages.disconnect = Some(LIST_PATH.into());
        pages.terminate = Some((context.task_manager, device.task));
    }
    crate::fleet::schedule::run(
        context,
        device.task,
        core::time::Duration::from_micros(10),
        #[cfg(feature = "code-store")]
        code_store::Index::blank(),
    )
    .await;
    assert_eq!(version(&device, NAME).await.as_deref(), Some("1.0.0"));
    assert_eq!(registry.pages.lock().unwrap().archive_requests, 1);
}

/// The next checks must not fill the flash memory again each hour.
#[task::test]
async fn a_full_file_system_counts_as_a_refused_archive() {
    let (mut device, mut registry) = member(false).await;
    // The archive does not fit in the other 128 KiB of the disk.
    let space = alloc::vec![0; 384 * 1024];
    write(device.vfs, device.task, "/temporary/space", &space).await;
    let developer = signer(1);
    let bytes = alloc::vec![0x55; 128 * 1024];
    let mut large = Fixture::native("1.0.0", &developer);
    large.program_bytes = &bytes;
    registry.publish(&[&large]);
    publish(&registry, &list(2, &[&large]));
    let (_, _, errors) = output(&device, APPLY).await;
    assert!(errors.contains("cannot write download"), "{errors}");
    let mut session = transaction::begin(device.vfs, device.task).await.unwrap();
    let result = crate::fleet::apply(&mut device.standard, &mut session).await;
    assert!(result.is_err() && session.archive_read);
}

/// A power device that only accepts a restart.
#[cfg(feature = "package-services")]
struct Power;

#[cfg(feature = "package-services")]
impl MountOperations for Power {}
#[cfg(feature = "package-services")]
impl DirectCharacterDevice for Power {}

#[cfg(feature = "package-services")]
impl DirectBaseOperations for Power {
    fn read(
        &self,
        _: &mut Context<'_>,
        _: &mut [u8],
        _: Size,
    ) -> Poll<xila::io_error::Result<usize>> {
        Poll::Ready(Ok(0))
    }

    fn write(&self, _: &mut Context<'_>, _: &[u8], _: Size) -> Poll<xila::io_error::Result<usize>> {
        Poll::Ready(Ok(0))
    }

    fn control(
        &self,
        _: &mut Context<'_>,
        _: xila::file_system::ControlCommandIdentifier,
        _: &xila::shared::AnyByLayout,
        output: &mut xila::shared::AnyByLayout,
    ) -> Poll<xila::io_error::Result<()>> {
        *output.cast_mutable().unwrap() = xila::lifecycle::Action::Restart.capability().0;
        Poll::Ready(Ok(()))
    }
}

/// Run one check of the task. Return whether it ended without an error.
#[cfg(feature = "package-services")]
async fn check(device: &Device) -> bool {
    let checked = crate::fleet::schedule::run_check(
        device.standard.context,
        device.task,
        None,
        #[cfg(feature = "code-store")]
        code_store::Index::blank(),
    );
    checked.await.is_ok()
}

/// The check ends with an error after the change of a service. The next one finds
/// no difference in this package.
#[cfg(feature = "package-services")]
#[task::test]
async fn a_necessary_restart_stays_until_it_happens() {
    use xila::lifecycle::{Action, POWER_DEVICE_PATH, SYSTEM};

    let (device, mut registry) = member(true).await;
    let (context, vfs, task) = (device.standard.context, device.vfs, device.task);
    vfs.mount_character_device(task, POWER_DEVICE_PATH, Power)
        .await
        .unwrap();
    let developer = signer(1);
    let service = Fixture {
        services: &[("services/logger.json", r#"{"executable":"/logger"}"#)],
        ..named(FIRST, "1.0.0", &developer)
    };
    let last = named(LAST, "1.0.0", &developer);
    registry.publish(&[&service, &last]);
    publish(&registry, &list(2, &[&service, &last]));
    // The signal comes with the first archive, so the check stops before the second
    // package. The shutdown that sent the signal needs no other request.
    registry.pages.lock().unwrap().terminate = Some((context.task_manager, task));
    assert!(!check(&device).await);
    assert_eq!(version(&device, FIRST).await.as_deref(), Some("1.0.0"));
    assert_eq!(version(&device, LAST).await, None);
    assert!(SYSTEM.is_running());

    context.task_manager.pop_signal(task).unwrap();
    assert!(check(&device).await);
    assert_eq!(version(&device, LAST).await.as_deref(), Some("1.0.0"));
    assert_eq!(SYSTEM.action(), Some(Action::Restart));
}
