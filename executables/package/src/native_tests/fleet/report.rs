//! The report of a device to the owner of its fleet.
//!
//! The device keeps the last report in a static variable. The test runner gives
//! each test its own process.
use super::*;
use crate::{fleet::report::DESTINATION, http::REPORT_LIMIT};
use std::time::Instant;
use xila_package_manifest::fleet_report::{
    FLEET_REPORT_DESTINATION_FORMAT_VERSION, FleetReport, FleetReportDestination,
    decode_fleet_report, encode_fleet_report_destination,
};

const RECEIVER: &str = "https://receiver.example/reports";

/// Start the receiver, and copy the file that selects it to the device.
pub(in crate::native_tests) async fn receive(device: &Device, registry: &Registry) {
    let destination = FleetReportDestination {
        format_version: FLEET_REPORT_DESTINATION_FORMAT_VERSION,
        address: RECEIVER.into(),
        credential: "Bearer report".into(),
    };
    let text = encode_fleet_report_destination(&destination).unwrap();
    write(device.vfs, device.task, DESTINATION, text.as_bytes()).await;
    answer(registry, true);
}

fn answer(registry: &Registry, accepts: bool) {
    let files = &mut registry.pages.lock().unwrap().files;
    if accepts {
        files.insert(RECEIVER.into(), b"ignored".into());
    } else {
        files.remove(RECEIVER);
    }
}

fn count(registry: &Registry) -> usize {
    registry.pages.lock().unwrap().documents.len()
}

pub(in crate::native_tests) fn last(registry: &Registry) -> Option<FleetReport> {
    let pages = registry.pages.lock().unwrap();
    let (url, document) = pages.documents.last()?;
    assert_eq!(url, RECEIVER);
    Some(decode_fleet_report(document.as_bytes()).unwrap())
}

pub(super) fn reasons(report: &FleetReport) -> Vec<&str> {
    let packages = report.packages.iter();
    packages.map(|package| &*package.reason).collect()
}

#[task::test]
async fn a_device_reports_each_change_of_its_result() {
    let (mut device, mut registry) = member(false).await;
    let developer = signer(1);
    let first = named(FIRST, "1.0.0", &developer);
    let other = Fixture::native("1.0.0", &developer);
    registry.publish(&[&first]);
    device
        .install("install", &other.archive(), KEY_PATH)
        .await
        .unwrap();
    let wanted = list(2, &[&first]);
    publish(&registry, &wanted);
    // Without the file, the device sends nothing.
    package(&mut device.standard, APPLY).await.unwrap();
    assert_eq!(count(&registry), 0);

    receive(&device, &registry).await;
    for _ in 0..2 {
        package(&mut device.standard, APPLY).await.unwrap();
        assert_eq!(count(&registry), 1);
    }
    let report = last(&registry).unwrap();
    assert_eq!((&*report.fleet, &*report.group), (FLEET, "north"));
    let version = install::running_xila_version().to_string();
    assert_eq!((&*report.target, report.version), (RUNNING_TARGET, version));
    let saved = report.list.as_ref().unwrap();
    assert_eq!((saved.key_generation, saved.version), (1, 2));
    let document = encode_fleet_list(&wanted).unwrap();
    assert_eq!(
        saved.sha256,
        describe("document", document.as_bytes()).sha256
    );
    assert_eq!((report.packages.len(), &*report.result), (0, "complete"));
    // Each server gets only its own credential.
    let authorized = registry.pages.lock().unwrap().authorized.clone();
    assert_eq!(authorized, [(RECEIVER.into(), "Bearer report".into())]);

    // The removal waits until each installation is correct.
    let missing = named(LAST, "1.0.0", &developer);
    let mut removal = list(3, &[&first, &missing]);
    removal.remove.push(NAME.into());
    publish(&registry, &removal);
    package(&mut device.standard, APPLY).await.unwrap_err();
    let report = last(&registry).unwrap();
    assert_eq!(reasons(&report), ["not-listed", "removal-pending"]);
    assert_eq!(report.result, "incomplete");
    registry.publish(&[&first, &missing]);
    package(&mut device.standard, APPLY).await.unwrap();
    let report = last(&registry).unwrap();
    assert_eq!((report.packages.len(), &*report.result), (0, "complete"));
}

#[task::test]
async fn a_device_reports_a_list_that_it_cannot_use() {
    let (mut device, registry) = member(false).await;
    receive(&device, &registry).await;
    let source = format!("{SOURCE}{LIST_PATH}");
    let file = registry.pages.lock().unwrap().files.remove(&source);
    package(&mut device.standard, APPLY).await.unwrap_err();
    let report = last(&registry).unwrap();
    assert_eq!(report.result, "list-unavailable");
    assert_eq!(report.list.unwrap().version, 1);

    let mut damaged = file.unwrap();
    damaged[9] ^= 1;
    registry.pages.lock().unwrap().files.insert(source, damaged);
    // The device has no usable list either.
    write(device.vfs, device.task, LIST, b"damaged").await;
    package(&mut device.standard, APPLY).await.unwrap_err();
    let report = last(&registry).unwrap();
    assert_eq!((report.list, &*report.result), (None, "list-refused"));

    // The server is not the cause of this problem.
    write(device.vfs, device.task, CREDENTIAL, b"").await;
    package(&mut device.standard, APPLY).await.unwrap_err();
    assert_eq!(last(&registry).unwrap().result, "failed");
}

#[task::test]
async fn a_failed_recovery_is_reported() {
    let (mut device, mut registry) = member(false).await;
    let developer = signer(1);
    let release = named(FIRST, "1.0.0", &developer);
    registry.publish(&[&release]);
    publish(&registry, &list(2, &[&release]));
    package(&mut device.standard, APPLY).await.unwrap();
    let release = named(FIRST, "2.0.0", &developer);
    registry.publish(&[&release]);
    publish(&registry, &list(3, &[&release]));
    receive(&device, &registry).await;
    // The upgrade fails, and so does the way back to the earlier version.
    transaction::FAILED_ORIGIN_WRITES.store(usize::MAX, Ordering::Release);
    package(&mut device.standard, APPLY).await.unwrap_err();
    let problem = package(&mut device.standard, APPLY).await.unwrap_err();
    assert!(problem.contains("cannot recover"), "{problem}");
    let report = last(&registry).unwrap();
    assert_eq!((report.packages.len(), &*report.result), (0, "failed"));
    assert_eq!(report.list.unwrap().version, 3);
    transaction::FAILED_ORIGIN_WRITES.store(0, Ordering::Release);

    // Another command that runs is not a problem of the device.
    let reports = count(&registry);
    let lock = transaction::lock().unwrap();
    package(&mut device.standard, APPLY).await.unwrap_err();
    assert_eq!(count(&registry), reports);
    drop(lock);
    package(&mut device.standard, APPLY).await.unwrap();
    assert_eq!(last(&registry).unwrap().result, "complete");
}

#[task::test]
async fn a_receiver_that_does_not_finish_stops_nothing() {
    let (mut device, registry) = member(false).await;
    receive(&device, &registry).await;
    for (version, receiver) in [(2, Unfinished::Silent), (3, Unfinished::Continue)] {
        registry.pages.lock().unwrap().receiver = Some(receiver);
        publish(&registry, &list(version, &[]));
        let start = Instant::now();
        let (succeeded, _, errors) = output(&device, APPLY).await;
        assert!(succeeded && errors.is_empty(), "{errors}");
        assert!(start.elapsed() >= REPORT_LIMIT);
    }
    // A termination signal ends the request before the limit.
    let manager = device.standard.context.task_manager;
    {
        let mut pages = registry.pages.lock().unwrap();
        pages.receiver = Some(Unfinished::Silent);
        pages.terminate = Some((manager, device.task));
    }
    publish(&registry, &list(4, &[]));
    let start = Instant::now();
    package(&mut device.standard, APPLY).await.unwrap();
    assert!(start.elapsed() < REPORT_LIMIT);
    manager.pop_signal(device.task).unwrap();
    assert_eq!(count(&registry), 3);

    registry.pages.lock().unwrap().receiver = None;
    package(&mut device.standard, APPLY).await.unwrap();
    assert_eq!(count(&registry), 4);
    assert_eq!(last(&registry).unwrap().list.unwrap().version, 4);
}

#[task::test]
async fn a_failed_report_changes_no_package_and_no_result() {
    let (mut device, mut registry) = member(false).await;
    let developer = signer(1);
    let release = named(FIRST, "1.0.0", &developer);
    registry.publish(&[&release]);
    publish(&registry, &list(2, &[&release]));
    receive(&device, &registry).await;
    answer(&registry, false);
    // Three attempts, then a pause.
    for attempts in [1, 2, 3, 3] {
        let (succeeded, text, errors) = output(&device, APPLY).await;
        assert!(succeeded && errors.is_empty(), "{text} {errors}");
        assert_eq!(version(&device, FIRST).await.as_deref(), Some("1.0.0"));
        assert_eq!(count(&registry), attempts);
    }
    // A change of the result does not wait for the end of the pause.
    answer(&registry, true);
    publish(&registry, &list(3, &[&release]));
    package(&mut device.standard, APPLY).await.unwrap();
    assert_eq!(count(&registry), 4);

    write(device.vfs, device.task, DESTINATION, b"{}").await;
    publish(&registry, &list(4, &[&release]));
    let (succeeded, _, errors) = output(&device, APPLY).await;
    assert!(succeeded && errors.is_empty(), "{errors}");
    assert_eq!(count(&registry), 4);
}

/// Run one check of the task. The packages of the list `paused` wait.
async fn check(device: &Device, paused: Option<(u32, u64)>) {
    let checked = crate::fleet::schedule::run_check(
        device.standard.context,
        device.task,
        paused,
        #[cfg(feature = "code-store")]
        code_store::Index::blank(),
    );
    let _ = checked.await;
}

#[task::test]
async fn the_task_reports_each_check_with_a_result() {
    let (device, mut registry) = member(false).await;
    receive(&device, &registry).await;
    let developer = signer(1);
    let release = named(FIRST, "1.0.0", &developer);
    registry.publish(&[&release]);
    publish(&registry, &list(2, &[&release]));
    // The reason of a package that waits is not known, and another package command
    // that runs is not a problem of the device.
    check(&device, Some((1, 2))).await;
    let lock = transaction::lock().unwrap();
    check(&device, None).await;
    drop(lock);
    assert_eq!(count(&registry), 0);

    check(&device, None).await;
    assert_eq!(last(&registry).unwrap().result, "complete");
    // The upgrade fails, and then the recovery fails before the next check.
    let release = named(FIRST, "2.0.0", &developer);
    registry.publish(&[&release]);
    publish(&registry, &list(3, &[&release]));
    transaction::FAILED_ORIGIN_WRITES.store(usize::MAX, Ordering::Release);
    for (reports, result) in [(2, "incomplete"), (3, "failed")] {
        check(&device, None).await;
        assert_eq!(count(&registry), reports);
        assert_eq!(last(&registry).unwrap().result, result);
    }
}

/// The signal of the restart ends a request, so the report comes first.
#[cfg(feature = "package-services")]
#[task::test]
async fn the_task_sends_the_report_before_the_restart() {
    use xila::lifecycle::{Action, POWER_DEVICE_PATH, SYSTEM};

    let (mut device, mut registry) = member(true).await;
    let (context, vfs, task) = (device.standard.context, device.vfs, device.task);
    vfs.mount_character_device(task, POWER_DEVICE_PATH, Power)
        .await
        .unwrap();
    let developer = signer(1);
    let service = Fixture {
        services: &[("services/logger.json", r#"{"executable":"/logger"}"#)],
        ..named(FIRST, "1.0.0", &developer)
    };
    registry.publish(&[&service]);
    publish(&registry, &list(2, &[&service]));
    package(&mut device.standard, APPLY).await.unwrap();
    receive(&device, &registry).await;
    // A signal during the report prevents the request of the restart.
    registry.pages.lock().unwrap().terminate = Some((context.task_manager, task));
    check(&device, None).await;
    assert_eq!(last(&registry).unwrap().result, "restart-needed");
    assert_eq!(SYSTEM.action(), None);

    context.task_manager.pop_signal(task).unwrap();
    check(&device, None).await;
    assert_eq!(SYSTEM.action(), Some(Action::Restart));
}
