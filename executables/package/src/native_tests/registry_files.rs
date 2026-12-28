//! `package install ARCHIVE --registry-files DIRECTORY`.
//!
//! The test server has a complete registry in each test. A request that
//! replaces a refused local file would thus succeed, and the count shows it.

use super::*;

const FILES: &str = "/temporary/registry";
const ARCHIVE: &str = "/temporary/local.xpk";

/// Copy the files of the registry, without its archives, to the device.
async fn copy(device: &Device, registry: &Registry) {
    let files: Vec<_> = {
        let mut pages = registry.pages.lock().unwrap();
        pages.requests = 0;
        let prefix = format!("{}/", registry.url);
        let files = pages.files.iter();
        files
            .filter(|(url, _)| !url.ends_with(".xpk"))
            .filter_map(|(url, bytes)| Some((url.strip_prefix(&prefix)?.into(), bytes.clone())))
            .collect()
    };
    for (path, bytes) in files {
        let path: String = path;
        let path = format!("{FILES}/{path}");
        let (parent, _) = path.rsplit_once('/').unwrap();
        repository::ensure_directory(device.vfs, device.task, parent)
            .await
            .unwrap();
        write(device.vfs, device.task, &path, &bytes).await;
    }
}

/// Run `command` on the archive of `fixture` with the local files.
async fn run_local(device: &Device, command: &str, fixture: &Fixture<'_>) -> (bool, String) {
    write(device.vfs, device.task, ARCHIVE, &fixture.archive()).await;
    let words = [command, ARCHIVE, "--registry-files", FILES];
    let (succeeded, _, errors) = output(device, &words).await;
    (succeeded, errors)
}

/// The command must fail for the reason `expected`, without a request and
/// without a change of the installed version.
async fn refuse(
    device: &Device,
    registry: &Registry,
    command: &str,
    fixture: &Fixture<'_>,
    expected: &str,
) {
    let before = device.installed_version().await;
    let (succeeded, errors) = run_local(device, command, fixture).await;
    assert!(!succeeded, "accepted, expected: {expected}");
    assert!(errors.contains(expected), "{errors}, expected: {expected}");
    assert_eq!(registry.pages.lock().unwrap().requests, 0);
    assert_eq!(device.installed_version().await, before);
    assert!(before.is_some() || device.is_clean().await);
}

async fn accept(device: &Device, registry: &Registry, command: &str, fixture: &Fixture<'_>) {
    let (succeeded, errors) = run_local(device, command, fixture).await;
    assert!(succeeded, "{errors}");
    assert_eq!(registry.pages.lock().unwrap().requests, 0);
    assert_eq!(
        device.installed_version().await.as_deref(),
        Some(fixture.version)
    );
}

/// Each file of `paths`, and its signature, must be present and not changed.
async fn refuse_each_missing_or_changed_file(
    device: &Device,
    registry: &Registry,
    command: &str,
    fixture: &Fixture<'_>,
    paths: &[&str],
) {
    for path in paths {
        for name in [path.to_string(), format!("{path}{SIGNATURE_SUFFIX}")] {
            let local = format!("{FILES}/{name}");
            let original =
                registry.pages.lock().unwrap().files[&format!("{REGISTRY}/{name}")].clone();

            device
                .vfs
                .remove(device.task, Path::from_str(&local))
                .await
                .unwrap();
            let missing = format!("xila: {local} is missing");
            refuse(device, registry, command, fixture, &missing).await;

            let mut changed = original.clone();
            *changed.last_mut().unwrap() ^= 1;
            write(device.vfs, device.task, &local, &changed).await;
            // The entry of a rotation record is only a hash in the index, and
            // the installation checks its signature.
            let rejected = if name.starts_with("rotations/") && name.ends_with(SIGNATURE_SUFFIX) {
                "signature".into()
            } else {
                format!("xila: {path} rejected: ")
            };
            refuse(device, registry, command, fixture, &rejected).await;

            write(device.vfs, device.task, &local, &original).await;
        }
    }
}

#[task::test]
async fn local_registry_files_authorize_an_archive_without_a_request() {
    let device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let developer = signer(1);
    let first = Fixture::native("1.0.0", &developer);
    registry.publish(&[&first]);
    copy(&device, &registry).await;
    accept(&device, &registry, "install", &first).await;

    // The records are those of an installation over the network.
    let origin = repository::origin(device.vfs, device.task, NAME).await;
    let origin = origin.unwrap().unwrap();
    assert_eq!(origin.repository.as_deref(), Some("xila"));
    assert!(origin.package_key.is_some());
    let repositories = repository::list(device.vfs, device.task).await.unwrap();
    assert_eq!(repositories[0].url, REGISTRY);
    assert_eq!(repositories[0].root_version, 1);
    assert_eq!(repositories[0].index_version, 1);

    // The next upgrade can use the network again.
    registry.publish(&[&Fixture::native("1.1.0", &developer)]);
    let (succeeded, _, errors) = output(&device, &["upgrade", NAME]).await;
    assert!(succeeded, "{errors}");
    assert_eq!(device.installed_version().await.as_deref(), Some("1.1.0"));
}

/// A trusted key signed the member, so the device ignores it (package_manager
/// decision record 0041).
#[task::test]
async fn a_signed_manifest_with_an_added_member_installs_and_upgrades() {
    let device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let developer = signer(1);
    for (command, version) in [("install", "1.0.0"), ("upgrade", "1.1.0")] {
        let mut release = Fixture::native(version, &developer);
        release.added_member = true;
        registry.publish(&[&release]);
        copy(&device, &registry).await;
        accept(&device, &registry, command, &release).await;
    }
}

#[task::test]
async fn an_unsigned_manifest_with_an_added_member_is_refused() {
    let device = Device::new().await;
    let developer = signer(1);
    let mut release = Fixture::native("1.0.0", &developer);
    release.signer = None;
    release.added_member = true;
    write(device.vfs, device.task, ARCHIVE, &release.archive()).await;
    let words = ["install", ARCHIVE, "--allow-untrusted"];
    let (succeeded, _, errors) = output(&device, &words).await;
    assert!(!succeeded);
    assert!(errors.contains("package rejected"), "{errors}");
    assert!(device.is_clean().await);
}

#[task::test]
async fn a_missing_or_changed_registry_file_is_refused() {
    let device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let developer = signer(1);
    let release = Fixture::native("1.0.0", &developer);
    registry.publish(&[&release]);
    copy(&device, &registry).await;
    let entry = xila_package_manager::trust::entry_path(NAME, "1.0.0");
    let paths = [ROOT_PATH, INDEX_PATH, &entry];
    refuse_each_missing_or_changed_file(&device, &registry, "install", &release, &paths).await;
    accept(&device, &registry, "install", &release).await;
}

#[task::test]
async fn a_new_package_key_needs_its_local_rotation_record() {
    let device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let (previous, next) = (signer(1), signer(2));
    let first = Fixture::native("1.0.0", &previous);
    registry.publish(&[&first]);
    copy(&device, &registry).await;
    accept(&device, &registry, "install", &first).await;

    let mut second = Fixture::native("2.0.0", &next);
    second.previous = Some(&previous);
    registry.publish(&[&second]);
    copy(&device, &registry).await;
    let path = xila_package_manager::trust::rotation_path(NAME, 2);
    let paths = [path.as_str()];
    refuse_each_missing_or_changed_file(&device, &registry, "upgrade", &second, &paths).await;
    accept(&device, &registry, "upgrade", &second).await;
}

#[task::test]
async fn a_new_root_key_needs_each_local_root_version() {
    let device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let developer = signer(1);
    let first = Fixture::native("1.0.0", &developer);
    registry.publish(&[&first]);
    copy(&device, &registry).await;
    accept(&device, &registry, "install", &first).await;

    let second = Fixture::native("2.0.0", &developer);
    replace_the_root_key(&mut registry, &second);
    copy(&device, &registry).await;
    let path = root_version_path(2);
    let paths = [path.as_str()];
    refuse_each_missing_or_changed_file(&device, &registry, "upgrade", &second, &paths).await;
    accept(&device, &registry, "upgrade", &second).await;
}

#[task::test]
async fn older_local_registry_files_are_refused() {
    let device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let developer = signer(1);
    let (first, second) = (
        Fixture::native("1.0.0", &developer),
        Fixture::native("1.1.0", &developer),
    );
    registry.root_version = 2;
    registry.index_version = 4;
    registry.publish(&[&first, &second]);
    copy(&device, &registry).await;
    accept(&device, &registry, "install", &first).await;
    let older = "rejected: metadata version is older than an accepted one";

    registry.index_version = 3;
    registry.publish(&[&first, &second]);
    copy(&device, &registry).await;
    let expected = format!("xila: {INDEX_PATH} {older}");
    refuse(&device, &registry, "upgrade", &second, &expected).await;

    registry.index_version = 5;
    registry.root_version = 1;
    registry.publish(&[&first, &second]);
    copy(&device, &registry).await;
    let expected = format!("xila: {ROOT_PATH} {older}");
    refuse(&device, &registry, "upgrade", &second, &expected).await;
}

/// The signature is read within the limit of the trusted keys.
#[task::test]
async fn an_oversized_local_signature_is_refused() {
    let device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let developer = signer(1);
    let release = Fixture::native("1.0.0", &developer);
    registry.publish(&[&release]);
    copy(&device, &registry).await;
    let local = format!("{FILES}/{ROOT_PATH}{SIGNATURE_SUFFIX}");
    write(device.vfs, device.task, &local, &[1; 66]).await;
    let expected = format!("{local} is larger than 65 bytes");
    refuse(&device, &registry, "install", &release, &expected).await;
}

/// The expiry check is the check of the network path.
#[task::test]
async fn an_expired_local_index_is_refused() {
    let device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let developer = signer(1);
    let release = Fixture::native("1.0.0", &developer);
    registry.index_expires = 1_700_000_000;
    registry.publish(&[&release]);
    copy(&device, &registry).await;
    refuse(&device, &registry, "install", &release, "has expired").await;

    registry.index_expires = 4_000_000_000;
    registry.publish(&[&release]);
    copy(&device, &registry).await;
    device.standard.context.time_manager.invalidate();
    let expected = "cannot check the expiry";
    refuse(&device, &registry, "install", &release, expected).await;
}

#[task::test]
async fn local_registry_files_of_another_root_key_are_refused() {
    let device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let developer = signer(1);
    let release = Fixture::native("1.0.0", &developer);
    registry.root_keys = alloc::vec![12];
    registry.root_signer = 12;
    registry.publish(&[&release]);
    copy(&device, &registry).await;
    let expected = format!("xila: {ROOT_PATH} rejected: ");
    refuse(&device, &registry, "install", &release, &expected).await;
}

#[task::test]
async fn local_registry_files_do_not_authorize_another_archive() {
    let device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let (developer, other) = (signer(1), signer(2));
    let release = Fixture::native("1.0.0", &developer);
    registry.publish(&[&release]);
    copy(&device, &registry).await;

    // The same name and version, with other contents and with another key.
    let mut changed = Fixture::native("1.0.0", &developer);
    changed.resources = 1;
    let foreign = Fixture::native("1.0.0", &other);
    // The key of the entry must have signed the manifest.
    for (archive, expected) in [(&changed, "registry entry"), (&foreign, "InvalidSignature")] {
        refuse(&device, &registry, "install", archive, expected).await;
    }
    let unlisted = Fixture::native("2.0.0", &developer);
    refuse(&device, &registry, "install", &unlisted, "not found").await;

    registry.withdrawn = alloc::vec![(NAME, "1.0.0")];
    registry.publish(&[&release]);
    copy(&device, &registry).await;
    refuse(&device, &registry, "install", &release, WITHDRAWAL_REASON).await;
}

/// A program on a computer reads the exit status (decision record 0107).
#[task::test]
async fn each_refusal_of_a_local_archive_has_its_exit_status() {
    let device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let developer = signer(1);
    let release = Fixture::native("1.0.0", &developer);
    let mut other_target = Fixture::native("1.0.0", &developer);
    other_target.target = "thumbv7em-none-eabihf";
    let mut capabilities = Fixture::native("1.0.0", &developer);
    capabilities.capabilities = &["clipboard"];
    let mut changed = Fixture::native("1.0.0", &developer);
    changed.resources = 1;
    let install = ["install", ARCHIVE, "--registry-files", FILES];

    // The published package, the archive on the device, the end of the index.
    const LATER: u64 = 4_000_000_000;
    for (expected, published, archive, expires) in [
        // The clock of the device is after the end of the index.
        (4, &release, &release, 1_700_000_000),
        (5, &release, &changed, LATER),
        (6, &other_target, &other_target, LATER),
        (6, &capabilities, &capabilities, LATER),
        (0, &release, &release, LATER),
        // The package is installed.
        (1, &release, &release, LATER),
    ] {
        registry.index_expires = expires;
        registry.publish(&[published]);
        copy(&device, &registry).await;
        write(device.vfs, device.task, ARCHIVE, &archive.archive()).await;
        let (status, _, errors) = status(&device, &install).await;
        assert_eq!(status, expected, "{errors}");
    }

    let lock = transaction::lock().unwrap();
    assert_eq!(status(&device, &["remove", NAME]).await.0, 3);
    drop(lock);

    let signature = format!("{FILES}/{INDEX_PATH}{SIGNATURE_SUFFIX}");
    write(device.vfs, device.task, &signature, &[0]).await;
    assert_eq!(
        status(&device, &["upgrade", ARCHIVE, install[2], FILES])
            .await
            .0,
        5
    );
    device.standard.context.time_manager.invalidate();
    copy(&device, &registry).await;
    assert_eq!(
        status(&device, &["upgrade", ARCHIVE, install[2], FILES])
            .await
            .0,
        4
    );
    assert_eq!(status(&device, &["install"]).await.0, 1);
}

#[task::test]
async fn local_registry_files_belong_to_one_repository() {
    let device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let url = "https://other.example";
    Registry::configure(&device, registry.pages, "other", url).await;
    let release = Fixture::native("1.0.0", &signer(1)).archive();
    registry.publish(&[&Fixture::native("1.0.0", &signer(1))]);
    copy(&device, &registry).await;
    write(device.vfs, device.task, ARCHIVE, &release).await;

    // A `/` at the end of the directory has no effect.
    let files = format!("{FILES}/");
    let mut words = alloc::vec!["install", ARCHIVE, "--registry-files", &files];
    let (succeeded, _, errors) = output(&device, &words).await;
    assert!(!succeeded);
    assert!(errors.contains("choose it with --repository"), "{errors}");
    words.extend(["--repository", "xila"]);
    let (succeeded, _, errors) = output(&device, &words).await;
    assert!(succeeded, "{errors}");
    assert_eq!(registry.pages.lock().unwrap().requests, 0);
}

/// No option of a weaker check can accompany the directory.
#[task::test]
async fn local_registry_files_refuse_the_options_that_replace_the_registry() {
    let device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let release = Fixture::native("1.0.0", &signer(1)).archive();
    registry.publish(&[&Fixture::native("1.0.0", &signer(1))]);
    copy(&device, &registry).await;
    write(device.vfs, device.task, ARCHIVE, &release).await;
    for (target, option) in [
        (ARCHIVE, &["--allow-untrusted"][..]),
        (ARCHIVE, &["--public-key", KEY_PATH]),
        // The directory does not replace the download of a package.
        (NAME, &[]),
    ] {
        let words = [&["install", target, "--registry-files", FILES], option].concat();
        let (succeeded, _, errors) = output(&device, &words).await;
        assert!(!succeeded, "{words:?}");
        assert!(errors.contains("--registry-files"), "{errors}");
        assert!(device.is_clean().await);
    }
    assert_eq!(registry.pages.lock().unwrap().requests, 0);
}
