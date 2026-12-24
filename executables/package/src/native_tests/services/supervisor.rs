//! The installed services and the supervisor of Core: its limit, and services
//! that fail.

use super::*;
use core::{num::NonZeroUsize, time::Duration};
use xila::executable::ExecutableTrait;

/// The services of the image and of other packages count for the limit, and a
/// change does not touch them.
#[task::test]
async fn the_other_services_count_and_stay() {
    let device = Device::new().await;
    let developer = signer(1);
    // Two packages have an identifier that starts with the one of the test.
    let mut others = alloc::vec![
        format!("{NAME}.extra.a.json"),
        format!("{NAME}extra.a.json")
    ];
    others.extend(
        (others.len()..services::MAXIMUM_SERVICES - 1).map(|index| format!("{index}.json")),
    );
    others.sort();
    for name in &others {
        let path = format!("{}/{name}", services::DIRECTORY.as_str());
        write(device.vfs, device.task, &path, LOGGER.1.as_bytes()).await;
    }
    let two = fixture("1.0.0", &developer, &[SENSOR, LOGGER]).archive();
    let problem = run(&device, &two, &allowed(INSTALL)).await.unwrap_err();
    assert!(problem.contains("at most 8 services"), "{problem}");
    assert!(device.is_clean().await);
    let one = fixture("1.0.0", &developer, &[SENSOR]).archive();
    run(&device, &one, &allowed(INSTALL)).await.unwrap();
    // An upgrade replaces its own service.
    let one = fixture("1.1.0", &developer, &[LOGGER]).archive();
    run(&device, &one, &allowed(UPGRADE)).await.unwrap();
    assert_eq!(installed(&device).await.len(), services::MAXIMUM_SERVICES);
    run(&device, &[], &["remove", NAME]).await.unwrap();
    let files = installed(&device).await;
    assert!(files.iter().map(|file| &file.0).eq(&others), "{files:?}");
}

/// The installer refuses too many files before it reads one: these are not valid.
#[task::test]
async fn too_many_services_are_refused_before_they_are_read() {
    let device = Device::new().await;
    let names: Vec<_> = (0..=services::MAXIMUM_SERVICES)
        .map(|index| format!("services/{index}.json"))
        .collect();
    let services: Vec<_> = names.iter().map(|name| (name.as_str(), "{")).collect();
    for (count, message) in [(names.len(), "at most 8 services"), (8, "not valid")] {
        let archive = fixture("1.0.0", &signer(1), &services[..count]).archive();
        let problem = run(&device, &archive, &INSTALL).await.unwrap_err();
        assert!(problem.contains(message), "{problem}");
    }
}

static FAILED_RUNS: AtomicUsize = AtomicUsize::new(0);
static HEALTHY_RUNS: AtomicUsize = AtomicUsize::new(0);

struct Failing;
impl ExecutableTrait for Failing {
    fn main(_: Standard<'static>, _: Vec<String>) -> executable::MainFuture {
        Box::pin(async {
            FAILED_RUNS.fetch_add(1, Ordering::Relaxed);
            Err(NonZeroUsize::MIN)
        })
    }
}

/// Runs until the supervisor abandoned the other service.
struct Healthy;
impl ExecutableTrait for Healthy {
    fn main(_: Standard<'static>, _: Vec<String>) -> executable::MainFuture {
        Box::pin(async {
            HEALTHY_RUNS.fetch_add(1, Ordering::Relaxed);
            while FAILED_RUNS.load(Ordering::Relaxed) <= usize::from(services::MAXIMUM_RESTARTS) {
                task::Manager::sleep(Duration::from_millis(1)).await;
            }
            Ok(())
        })
    }
}

/// The supervisor of Core runs the installed files. A service that fails, one
/// whose program is missing and a healthy one do not disturb each other.
#[task::test]
async fn a_service_that_fails_does_not_stop_another_one() {
    let device = Device::new().await;
    let developer = signer(1);
    let (context, vfs, task) = (device.standard.context, device.vfs, device.task);
    executable::mount_executables!(
        context,
        vfs,
        task,
        &[
            (&"/system/executables/failing", Failing),
            (&"/system/executables/healthy", Healthy),
        ]
    )
    .await
    .unwrap();
    let programs = [
        "/system/executables/failing",
        "/system/executables/healthy",
        "@bundle/missing",
    ]
    .map(|program| format!(r#"{{"executable":"{program}"}}"#));
    let services = [
        ("services/failing.json", programs[0].as_str()),
        ("services/healthy.json", programs[1].as_str()),
        ("services/missing.json", programs[2].as_str()),
    ];
    let archive = fixture("1.0.0", &developer, &services).archive();
    run(&device, &archive, &allowed(INSTALL)).await.unwrap();
    // A failed run is shorter than the 60 units that reset the restart count.
    services::run(context, task, Duration::from_millis(20)).await;
    assert_eq!(
        FAILED_RUNS.load(Ordering::Relaxed),
        1 + usize::from(services::MAXIMUM_RESTARTS)
    );
    assert_eq!(HEALTHY_RUNS.load(Ordering::Relaxed), 1);
}
