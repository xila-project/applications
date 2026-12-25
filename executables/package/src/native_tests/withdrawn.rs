use super::*;

const LIST: &[&str] = &["list"];
const WARNING: &str = "xila withdrew the installed version 1.0.0: unsafe parser";

#[task::test]
async fn a_withdrawn_version_is_not_installed() {
    let device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let developer = signer(1);
    let (old, new) = (
        Fixture::native("1.0.0", &developer),
        Fixture::native("1.1.0", &developer),
    );
    let archive = "/temporary/withdrawn.xpk";
    write(device.vfs, device.task, archive, &new.archive()).await;

    registry.withdrawn = alloc::vec![(NAME, "1.0.0"), (NAME, "1.1.0")];
    registry.publish(&[&old, &new]);
    let (succeeded, _, errors) = output(&device, &["install", NAME]).await;
    assert!(!succeeded);
    assert!(errors.contains("withdrawn by the registry"), "{errors}");

    // The exact version gives the reason, also for a copy of its archive.
    registry.withdrawn = alloc::vec![(NAME, "1.1.0")];
    registry.publish(&[&old, &new]);
    for package in [format!("{NAME}@1.1.0").as_str(), archive] {
        let (succeeded, _, errors) = output(&device, &["install", package]).await;
        assert!(!succeeded);
        assert!(errors.contains(WITHDRAWAL_REASON), "{errors}");
        assert!(device.is_clean().await);
    }

    let (succeeded, _, errors) = output(&device, &["install", NAME]).await;
    assert!(succeeded, "{errors}");
    assert_eq!(device.installed_version().await.as_deref(), Some("1.0.0"));
}

/// The warning needs no network: the state of the repository holds it.
#[task::test]
async fn the_list_warns_about_an_installed_withdrawn_version() {
    let device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let developer = signer(1);
    let old = Fixture::native("1.0.0", &developer);
    registry.publish(&[&old]);
    let (succeeded, _, errors) = output(&device, &["install", NAME]).await;
    assert!(succeeded, "{errors}");
    let (_, listed, errors) = output(&device, LIST).await;
    assert!(errors.is_empty(), "{errors}");

    // The upgrade has no version to install, but it saves the new state.
    registry.withdrawn = alloc::vec![(NAME, "1.0.0")];
    registry.publish(&[&old]);
    let (succeeded, _, _) = output(&device, &["upgrade", NAME]).await;
    assert!(!succeeded);
    registry.pages.lock().unwrap().requests = 0;
    let (succeeded, still_listed, errors) = output(&device, LIST).await;
    assert!(succeeded);
    assert_eq!(still_listed, listed);
    assert!(errors.contains(WARNING), "{errors}");
    assert_eq!(registry.pages.lock().unwrap().requests, 0);

    // A replaced version gives no warning, although the state still names it.
    registry.publish(&[&old, &Fixture::native("1.1.0", &developer)]);
    let (succeeded, _, errors) = output(&device, &["upgrade", NAME]).await;
    assert!(succeeded, "{errors}");
    let (_, _, errors) = output(&device, LIST).await;
    assert!(errors.is_empty(), "{errors}");
    let saved = repository::withdrawn(device.vfs, device.task)
        .await
        .unwrap();
    assert_eq!(saved.len(), 1);

    // An index without a withdrawal clears the state.
    registry.withdrawn.clear();
    registry.publish(&[&Fixture::native("1.2.0", &developer)]);
    let (succeeded, _, errors) = output(&device, &["upgrade", NAME]).await;
    assert!(succeeded, "{errors}");
    let saved = repository::withdrawn(device.vfs, device.task)
        .await
        .unwrap();
    assert!(saved.is_empty());
}
