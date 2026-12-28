//! `package upgrade --allow-downgrade`.

use super::*;
use xila_package_manifest::MANIFEST_PATH;

const WARNING: &str = "The user data stay.";
const KEY_HINT: &str = "To install it, remove the package first.";

#[task::test]
async fn a_named_older_version_needs_the_downgrade_option() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let mut registry = Registry::mount(&device).await;
    let old = Fixture::native("1.0.0", &developer);
    let new = Fixture::native("1.1.0", &developer);
    registry.publish(&[&old, &new]);
    package(&mut device.standard, &["install", NAME])
        .await
        .unwrap();

    let named = format!("{NAME}@1.0.0");
    let (succeeded, output, errors) = output(&device, &["upgrade", &named]).await;
    assert!(!succeeded);
    assert!(errors.contains("is not newer"), "{errors}");
    assert!(!output.contains(WARNING), "{output}");

    let downgrade = ["upgrade", &named, "--allow-downgrade"];
    let (succeeded, output, errors) = super::output(&device, &downgrade).await;
    assert!(succeeded, "{errors}");
    let warning = output.find(WARNING).expect("the warning");
    let done = output
        .find(&format!("Downgraded {NAME} from 1.1.0 to 1.0.0"))
        .expect("the result");
    assert!(warning < done, "{output}");
    assert_eq!(device.installed_version().await.as_deref(), Some("1.0.0"));

    // The installed version is not installed again.
    let (succeeded, _, errors) = super::output(&device, &downgrade).await;
    assert!(!succeeded);
    assert!(errors.contains("is not newer"), "{errors}");

    // A normal upgrade does not change.
    let (succeeded, output, errors) = super::output(&device, &["upgrade", NAME]).await;
    assert!(succeeded, "{errors}");
    assert!(
        output.starts_with(&format!(
            "Downloading {NAME} 1.1.0...\nUpgraded {NAME} from 1.0.0 to 1.1.0"
        )),
        "{output}"
    );
}

#[task::test]
async fn a_bundle_without_an_origin_record_refuses_an_older_version() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let mut registry = Registry::mount(&device).await;
    let old = Fixture::native("1.0.0", &developer);
    let new = Fixture::native("1.1.0", &developer);
    registry.publish(&[&new]);
    package(&mut device.standard, &["install", NAME])
        .await
        .unwrap();
    device
        .vfs
        .remove(device.task, Path::from_str(&LAYOUT.origin(NAME)))
        .await
        .unwrap();
    registry.publish(&[&old, &new]);

    let named = format!("{NAME}@1.0.0");
    let (succeeded, _, errors) = output(&device, &["upgrade", &named]).await;
    assert!(!succeeded);
    // The check before the download refuses it, not the activation.
    assert!(errors.contains("cannot upgrade package"), "{errors}");
    assert!(errors.contains("is not newer"), "{errors}");
    assert_eq!(device.installed_version().await.as_deref(), Some("1.1.0"));

    // Without a manifest, the version is unknown.
    let manifest = format!("{}/{MANIFEST_PATH}", LAYOUT.bundle(NAME));
    device
        .vfs
        .remove(device.task, Path::from_str(&manifest))
        .await
        .unwrap();
    let (succeeded, _, errors) = output(&device, &["upgrade", &named]).await;
    assert!(!succeeded);
    assert!(
        errors.contains(&format!("package remove {NAME}")),
        "{errors}"
    );
}

#[task::test]
async fn the_downgrade_option_needs_one_named_version() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let mut registry = Registry::mount(&device).await;
    registry.publish(&[&Fixture::native("1.0.0", &developer)]);
    package(&mut device.standard, &["install", NAME])
        .await
        .unwrap();
    let requests = registry.pages.lock().unwrap().requests;

    let refused: &[&[&str]] = &[
        &["upgrade", NAME, "--allow-downgrade"],
        #[cfg(feature = "package-updates")]
        &["upgrade", "--all", "--allow-downgrade"],
    ];
    for words in refused {
        let (succeeded, output, errors) = super::output(&device, words).await;
        assert!(!succeeded, "{words:?}");
        assert!(errors.contains("name@version"), "{errors}");
        assert!(output.is_empty(), "{output}");
    }
    assert_eq!(registry.pages.lock().unwrap().requests, requests);
}

#[task::test]
async fn a_downgrade_does_not_cross_a_key_rotation() {
    let mut device = Device::new().await;
    let (first, second) = (signer(1), signer(2));
    let mut registry = Registry::mount(&device).await;
    let old = Fixture::native("1.0.0", &first);
    let new = Fixture {
        previous: Some(&first),
        ..Fixture::native("2.0.0", &second)
    };
    registry.publish(&[&old, &new]);
    package(&mut device.standard, &["install", NAME])
        .await
        .unwrap();
    let downloads = registry.pages.lock().unwrap().archive_requests;

    let named = format!("{NAME}@1.0.0");
    let error = package(
        &mut device.standard,
        &["upgrade", &named, "--allow-downgrade"],
    )
    .await
    .unwrap_err();
    assert!(error.contains("package key continuity failed"), "{error}");
    assert!(error.contains(KEY_HINT), "{error}");
    assert_eq!(registry.pages.lock().unwrap().archive_requests, downloads);
    assert_eq!(device.installed_version().await.as_deref(), Some("2.0.0"));
}

#[task::test]
async fn a_local_archive_downgrades_only_with_the_pinned_key() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let old = Fixture::native("1.0.0", &developer).archive();
    let new = Fixture::native("1.1.0", &developer).archive();
    device.install("install", &new, KEY_PATH).await.unwrap();

    let path = format!("/temporary/{NAME}.xpk");
    let other = Fixture::native("1.0.0", &signer(2)).archive();
    write(device.vfs, device.task, &path, &other).await;
    let error = package(
        &mut device.standard,
        &[
            "upgrade",
            &path,
            "--public-key",
            OTHER_KEY_PATH,
            "--allow-downgrade",
        ],
    )
    .await
    .unwrap_err();
    assert!(error.contains(KEY_HINT), "{error}");

    write(device.vfs, device.task, &path, &old).await;
    package(
        &mut device.standard,
        &[
            "upgrade",
            &path,
            "--public-key",
            KEY_PATH,
            "--allow-downgrade",
        ],
    )
    .await
    .unwrap();
    assert_eq!(device.installed_version().await.as_deref(), Some("1.0.0"));
}

#[task::test]
async fn a_downgrade_that_a_recovery_completes_is_reported() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let mut registry = Registry::mount(&device).await;
    let old = Fixture::native("1.0.0", &developer);
    let new = Fixture::native("1.1.0", &developer);
    registry.publish(&[&old, &new]);
    package(&mut device.standard, &["install", NAME])
        .await
        .unwrap();

    transaction::FAILED_ORIGIN_WRITES.store(1, Ordering::Release);
    let named = format!("{NAME}@1.0.0");
    let words = ["upgrade", &named, "--allow-downgrade"];
    let (succeeded, output, errors) = super::output(&device, &words).await;
    assert!(succeeded, "{errors}");
    assert!(
        output.contains(&format!("Downgraded {NAME} from 1.1.0 to 1.0.0")),
        "{output}"
    );
}
