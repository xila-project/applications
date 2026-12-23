use super::*;

const LIST: &[&str] = &["list"];
const LIST_REPOSITORIES: &[&str] = &["repository", "list"];

#[task::test]
async fn an_unreadable_repository_is_listed_and_can_be_removed() {
    let mut device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    registry.publish(&[&Fixture::native("1.0.0", &signer(1))]);
    let path = format!("{}/broken.json", repository::REPOSITORIES);
    write(device.vfs, device.task, &path, b"{").await;

    let (succeeded, listed, errors) = output(&device, LIST_REPOSITORIES).await;
    assert!(succeeded, "{errors}");
    assert_eq!(listed.lines().count(), 1);
    assert!(listed.starts_with("xila\t"), "{listed}");
    assert!(
        errors.contains("package repository remove broken"),
        "{errors}"
    );

    // Trust does not change: an installation from any repository still stops.
    let error = package(&mut device.standard, &["install", NAME])
        .await
        .unwrap_err();
    assert!(
        error.contains("package repository remove broken"),
        "{error}"
    );
    assert_eq!(device.installed_version().await, None);

    package(&mut device.standard, &["repository", "remove", "broken"])
        .await
        .unwrap();
    package(&mut device.standard, &["install", NAME])
        .await
        .unwrap();
    assert_eq!(device.installed_version().await.as_deref(), Some("1.0.0"));
}

#[task::test]
async fn a_package_with_an_unreadable_origin_is_listed_and_can_be_removed() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let first = Fixture::native("1.0.0", &developer).archive();
    device.install("install", &first, KEY_PATH).await.unwrap();
    let path = LAYOUT.origin(NAME);
    let mut origin = Vec::new();
    File::read_from_path(device.vfs, device.task, Path::from_str(&path), &mut origin)
        .await
        .unwrap();
    let current = String::from_utf8(origin).unwrap();
    let old = current.replace(
        &format!(r#""format_version":{ORIGIN_FORMAT_VERSION}"#),
        r#""format_version":2"#,
    );
    assert_ne!(current, old);
    write(device.vfs, device.task, &path, old.as_bytes()).await;

    let hint = format!("package remove {NAME}");
    let (succeeded, listed, errors) = output(&device, LIST).await;
    assert!(succeeded, "{errors}");
    assert_eq!(listed, format!("{NAME}\n"));
    assert!(errors.contains(&hint), "{errors}");

    // The origin pins the package key, so an upgrade must not ignore it.
    let second = Fixture::native("2.0.0", &developer).archive();
    let error = device
        .install("upgrade", &second, KEY_PATH)
        .await
        .unwrap_err();
    assert!(error.contains(&hint), "{error}");
    assert_eq!(device.installed_version().await.as_deref(), Some("1.0.0"));

    let (succeeded, _, errors) = output(&device, &["remove", NAME]).await;
    assert!(succeeded, "{errors}");
    assert!(errors.contains("invalid origin"), "{errors}");
    assert!(device.is_clean().await);
    let mut storage = transaction::VirtualStorage::new(device.vfs, device.task);
    assert!(!storage.exists(&path).await.unwrap());
    device.install("install", &second, KEY_PATH).await.unwrap();
}

/// The name of the package selects the path of the record.
#[task::test]
async fn a_removal_deletes_no_record_outside_the_origins() {
    let mut device = Device::new().await;
    let path = LAYOUT.origin("../other");
    repository::ensure_directory(device.vfs, device.task, repository::ORIGINS)
        .await
        .unwrap();
    write(device.vfs, device.task, &path, b"{").await;
    package(&mut device.standard, &["remove", "../other"])
        .await
        .unwrap_err();
    let mut storage = transaction::VirtualStorage::new(device.vfs, device.task);
    assert!(storage.exists(&path).await.unwrap());
}
