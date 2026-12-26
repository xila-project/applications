//! `package rollback` (`package-rollback`).

use super::*;

const WARNING: &str = "The user data stay.";
const NO_PREVIOUS: &str = "has no recorded older version";
const OTHER_ARCHIVE: &str = "another archive than the pinned one";
const USER_DATA: &str = "/configuration/applications/example.xila.native.json";
const V1: &[u8] = b"\x7fELF native program v1";
const V2: &[u8] = b"\x7fELF native program v2";

fn fixture_with_bytes<'a>(version: &'a str, key: &'a SigningKey, bytes: &'a [u8]) -> Fixture<'a> {
    Fixture {
        program_bytes: bytes,
        ..Fixture::native(version, key)
    }
}

async fn installed_program(device: &Device) -> Vec<u8> {
    let path = format!("{}/executables/hello", LAYOUT.bundle(NAME));
    let mut bytes = Vec::new();
    File::read_from_path(device.vfs, device.task, Path::from_str(&path), &mut bytes)
        .await
        .unwrap();
    bytes
}

async fn upgraded_from_registry(
    developer: &SigningKey,
) -> (Device, Registry, Fixture<'_>, Fixture<'_>) {
    let mut device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let first = fixture_with_bytes("1.0.0", developer, V1);
    let second = fixture_with_bytes("1.1.0", developer, V2);
    registry.publish(&[&first]);
    package(&mut device.standard, &["install", NAME])
        .await
        .unwrap();
    registry.publish(&[&first, &second]);
    package(&mut device.standard, &["upgrade", NAME])
        .await
        .unwrap();
    (device, registry, first, second)
}

#[task::test]
async fn repository_rollback_restores_previous_version_keeps_data_and_clears_history() {
    let developer = signer(1);
    let (mut device, registry, first, _) = upgraded_from_registry(&developer).await;
    let digest_v1 = describe("archive", &first.archive()).sha256;
    write(device.vfs, device.task, USER_DATA, b"{\"kept\":true}").await;
    assert_eq!(device.installed_version().await.as_deref(), Some("1.1.0"));
    assert_eq!(installed_program(&device).await, V2);

    // `package info` shows the recorded previous version and digest offline.
    let (ok, info, err) = output(&device, &["info", NAME]).await;
    assert!(ok, "{err}");
    assert!(
        info.contains(&format!("previous:       1.0.0 ({digest_v1})")),
        "{info}"
    );

    // Roll back restores 1.0.0, warns first, keeps user data and clears previous.
    let (ok, out, err) = output(&device, &["rollback", NAME]).await;
    assert!(ok, "{err}");
    let warning = out.find(WARNING).expect("warning");
    let done = out
        .find(&format!(
            "The previous version 1.0.0 of {NAME} is back. The next upgrade installs 1.1.0 again while xila lists it."
        ))
        .expect("result");
    assert!(warning < done, "{out}");
    assert_eq!(device.installed_version().await.as_deref(), Some("1.0.0"));
    assert_eq!(installed_program(&device).await, V1);
    let mut data = Vec::new();
    File::read_from_path(
        device.vfs,
        device.task,
        Path::from_str(USER_DATA),
        &mut data,
    )
    .await
    .unwrap();
    assert_eq!(data, b"{\"kept\":true}");

    let (ok, info, err) = output(&device, &["info", NAME]).await;
    assert!(ok, "{err}");
    assert!(!info.contains("previous:"), "{info}");

    // A second rollback fails offline with zero network requests.
    registry.pages.lock().unwrap().requests = 0;
    let (ok, out, err) = output(&device, &["rollback", NAME]).await;
    assert!(!ok);
    assert!(out.is_empty(), "{out}");
    assert!(err.contains(NO_PREVIOUS), "{err}");
    assert_eq!(registry.pages.lock().unwrap().requests, 0);

    // A rollback completed by recovery succeeds and clears previous.
    package(&mut device.standard, &["upgrade", NAME])
        .await
        .unwrap();
    transaction::FAILED_ORIGIN_WRITES.store(1, Ordering::Release);
    let (ok, out, err) = output(&device, &["rollback", NAME]).await;
    assert!(ok, "{err}");
    assert!(
        out.contains(&format!("The previous version 1.0.0 of {NAME} is back.")),
        "{out}"
    );
    let origin = repository::origin(device.vfs, device.task, NAME)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(origin.version, "1.0.0");
    assert_eq!(origin.previous(), None);
}

#[task::test]
async fn repository_rollback_refuses_withdrawn_unlisted_and_digest_mismatch() {
    let developer = signer(1);
    let (device, mut registry, first, second) = upgraded_from_registry(&developer).await;

    // Withdrawn previous version is refused before any archive download.
    registry.withdrawn = alloc::vec![(NAME, "1.0.0")];
    registry.publish(&[&first, &second]);
    registry.pages.lock().unwrap().archive_requests = 0;
    let (ok, _, err) = output(&device, &["rollback", NAME]).await;
    assert!(!ok);
    assert!(err.contains(WITHDRAWAL_REASON), "{err}");
    assert_eq!(registry.pages.lock().unwrap().archive_requests, 0);
    assert_eq!(device.installed_version().await.as_deref(), Some("1.1.0"));

    // Unlisted previous version is refused before any archive download.
    registry.withdrawn.clear();
    registry.publish(&[&second]);
    registry.pages.lock().unwrap().archive_requests = 0;
    let (ok, _, err) = output(&device, &["rollback", NAME]).await;
    assert!(!ok);
    assert!(err.contains("not found"), "{err}");
    assert_eq!(registry.pages.lock().unwrap().archive_requests, 0);
    assert_eq!(device.installed_version().await.as_deref(), Some("1.1.0"));

    // A substituted signed archive under the same version fails the digest pin before download.
    let substituted = fixture_with_bytes("1.0.0", &developer, b"\x7fELF substituted");
    registry.publish(&[&substituted, &second]);
    registry.pages.lock().unwrap().archive_requests = 0;
    let (ok, _, err) = output(&device, &["rollback", NAME]).await;
    assert!(!ok);
    assert!(err.contains(OTHER_ARCHIVE), "{err}");
    assert_eq!(registry.pages.lock().unwrap().archive_requests, 0);
    assert_eq!(device.installed_version().await.as_deref(), Some("1.1.0"));

    // An origin whose previous_version is newer than version is refused offline.
    let mut origin = repository::origin(device.vfs, device.task, NAME)
        .await
        .unwrap()
        .unwrap();
    origin.previous_version = Some("2.0.0".into());
    let encoded = xila_package_manifest::encode_origin(&origin).unwrap();
    write(
        device.vfs,
        device.task,
        &LAYOUT.origin(NAME),
        encoded.as_bytes(),
    )
    .await;
    registry.pages.lock().unwrap().requests = 0;
    let (ok, _, err) = output(&device, &["rollback", NAME]).await;
    assert!(!ok);
    assert!(err.contains(NO_PREVIOUS), "{err}");
    assert_eq!(registry.pages.lock().unwrap().requests, 0);
}

#[task::test]
async fn rollback_of_a_repository_package_refuses_a_key_and_a_rotation() {
    let (first_key, second_key) = (signer(1), signer(2));
    let (mut device, mut registry, first, second) = upgraded_from_registry(&first_key).await;

    // The given key does not replace the repository of the package.
    let archive_path = "/temporary/first.xpk";
    write(device.vfs, device.task, archive_path, &first.archive()).await;
    for (words, reason) in [
        (
            &["rollback", NAME, archive_path, "--public-key", KEY_PATH][..],
            "it was installed from xila, not from a local archive",
        ),
        (
            &["rollback", NAME, "--public-key", KEY_PATH],
            "only apply to local archives",
        ),
    ] {
        let (ok, _, err) = output(&device, words).await;
        assert!(!ok, "{words:?}");
        assert!(err.contains(reason), "{err}");
    }

    // Without a key, a local copy of the recorded archive saves the download.
    // Another older version is refused, although the signed index lists it.
    let oldest = fixture_with_bytes("0.9.0", &first_key, V1);
    registry.publish(&[&oldest, &first, &second]);
    write(device.vfs, device.task, archive_path, &oldest.archive()).await;
    let (ok, _, err) = output(&device, &["rollback", NAME, archive_path]).await;
    assert!(!ok);
    assert!(err.contains(OTHER_ARCHIVE), "{err}");
    assert_eq!(device.installed_version().await.as_deref(), Some("1.1.0"));
    write(device.vfs, device.task, archive_path, &first.archive()).await;
    registry.pages.lock().unwrap().archive_requests = 0;
    let (ok, _, err) = output(&device, &["rollback", NAME, archive_path]).await;
    assert!(ok, "{err}");
    assert_eq!(registry.pages.lock().unwrap().archive_requests, 0);
    assert_eq!(device.installed_version().await.as_deref(), Some("1.0.0"));
    package(&mut device.standard, &["upgrade", NAME])
        .await
        .unwrap();

    // Key rotation clears origin.previous, so rollback refuses offline with zero requests.
    let rotated = Fixture {
        previous: Some(&first_key),
        ..fixture_with_bytes("2.0.0", &second_key, V1)
    };
    registry.publish(&[&first, &second, &rotated]);
    package(&mut device.standard, &["upgrade", NAME])
        .await
        .unwrap();
    let origin = repository::origin(device.vfs, device.task, NAME)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(origin.previous(), None);
    registry.pages.lock().unwrap().requests = 0;
    let (ok, _, err) = output(&device, &["rollback", NAME]).await;
    assert!(!ok);
    assert!(err.contains(NO_PREVIOUS), "{err}");
    assert_eq!(registry.pages.lock().unwrap().requests, 0);
}

#[task::test]
async fn local_public_key_rollback_checks_key_identity_and_pinned_digest() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let first = fixture_with_bytes("1.0.0", &developer, V1).archive();
    let second = fixture_with_bytes("1.1.0", &developer, V2).archive();
    let altered = fixture_with_bytes("1.0.0", &developer, b"\x7fELF other").archive();
    device.install("install", &first, KEY_PATH).await.unwrap();
    device.install("upgrade", &second, KEY_PATH).await.unwrap();

    let path = "/temporary/rollback.xpk";
    write(device.vfs, device.task, path, &first).await;
    for words in [&["rollback", NAME][..], &["rollback", NAME, path]] {
        let (ok, _, err) = output(&device, words).await;
        assert!(!ok, "{words:?}");
        assert!(err.contains("installed from a local archive"), "{err}");
    }

    let (ok, _, err) = output(
        &device,
        &["rollback", NAME, path, "--public-key", OTHER_KEY_PATH],
    )
    .await;
    assert!(!ok);
    assert!(err.contains("package rejected"), "{err}");

    let forged = fixture_with_bytes("1.0.0", &signer(2), V1).archive();
    write(device.vfs, device.task, path, &forged).await;
    let (ok, _, err) = output(
        &device,
        &["rollback", NAME, path, "--public-key", OTHER_KEY_PATH],
    )
    .await;
    assert!(!ok);
    assert!(err.contains(OTHER_ARCHIVE), "{err}");

    for archive in [&second, &altered] {
        write(device.vfs, device.task, path, archive).await;
        let (ok, _, err) =
            output(&device, &["rollback", NAME, path, "--public-key", KEY_PATH]).await;
        assert!(!ok);
        assert!(err.contains(OTHER_ARCHIVE), "{err}");
    }
    assert_eq!(device.installed_version().await.as_deref(), Some("1.1.0"));

    write(device.vfs, device.task, path, &first).await;
    let (ok, out, err) = output(&device, &["rollback", NAME, path, "--public-key", KEY_PATH]).await;
    assert!(ok, "{err}");
    assert!(out.contains(WARNING), "{out}");
    assert!(
        out.contains(&format!("The previous version 1.0.0 of {NAME} is back.")),
        "{out}"
    );
    assert_eq!(device.installed_version().await.as_deref(), Some("1.0.0"));
    assert_eq!(installed_program(&device).await, V1);

    let (ok, _, err) = output(&device, &["rollback", NAME, path, "--public-key", KEY_PATH]).await;
    assert!(!ok);
    assert!(err.contains(NO_PREVIOUS), "{err}");
}

#[task::test]
async fn rollback_requires_root_and_rejects_uninstalled_or_invalid_name() {
    let mut device = Device::new().await;
    for name in [NAME, "../other"] {
        let (ok, _, err) = output(&device, &["rollback", name]).await;
        assert!(!ok);
        assert!(err.contains(NO_PREVIOUS), "{err}");
    }
    let user = device
        .standard
        .context
        .users_manager
        .get_user_identifier("administrator")
        .unwrap();
    device
        .standard
        .context
        .task_manager
        .set_user(device.task, user)
        .unwrap();
    let err = package(&mut device.standard, &["rollback", NAME])
        .await
        .unwrap_err();
    assert!(err.contains("sudo package"), "{err}");
}

#[cfg(feature = "package-services")]
#[task::test]
async fn rollback_with_services_requires_approval_and_warns_about_restart() {
    use xila::services as core_services;

    const RESTART: &str = "A running service of the package continues with the old program until the next start of the device.";
    const SENSOR: (&str, &str) = (
        "services/sensor.json",
        r#"{"executable":"@bundle/executables/hello","restart":"always"}"#,
    );
    const LOGGER: (&str, &str) = ("services/logger.json", r#"{"executable":"/logger"}"#);
    const NEW_LOGGER: (&str, &str) = ("services/logger.json", r#"{"executable":"/new"}"#);
    const PATH: &str = "/temporary/service.xpk";

    let logger_body = async |device: &Device| {
        let mut storage = transaction::VirtualStorage::new(device.vfs, device.task);
        let path = format!("{}/{NAME}.logger.json", core_services::DIRECTORY.as_str());
        storage
            .read(&path, 1024)
            .await
            .unwrap()
            .map(|bytes| String::from_utf8(bytes).unwrap())
    };
    let run_archive = async |device: &Device, archive: &[u8], words: &[&str]| {
        write(device.vfs, device.task, PATH, archive).await;
        output(device, words).await
    };

    let device = Device::new().await;
    let developer = signer(1);
    let first = Fixture {
        services: &[SENSOR, LOGGER],
        ..fixture_with_bytes("1.0.0", &developer, V1)
    }
    .archive();
    let second = Fixture {
        services: &[SENSOR, NEW_LOGGER],
        ..fixture_with_bytes("2.0.0", &developer, V2)
    }
    .archive();
    let (ok, _, err) = run_archive(
        &device,
        &first,
        &[
            "install",
            PATH,
            "--public-key",
            KEY_PATH,
            "--allow-services",
        ],
    )
    .await;
    assert!(ok, "{err}");
    let (ok, _, err) = run_archive(
        &device,
        &second,
        &[
            "upgrade",
            PATH,
            "--public-key",
            KEY_PATH,
            "--allow-services",
        ],
    )
    .await;
    assert!(ok, "{err}");

    // Rollback refuses without --allow-services and keeps the 2.0.0 services.
    let (ok, _, err) = run_archive(
        &device,
        &first,
        &["rollback", NAME, PATH, "--public-key", KEY_PATH],
    )
    .await;
    assert!(!ok);
    assert!(err.contains("--allow-services"), "{err}");
    assert!(err.contains("/users/service.example.xila.native"), "{err}");
    assert_eq!(logger_body(&device).await.as_deref(), Some(NEW_LOGGER.1));

    // With --allow-services, rollback restores 1.0.0 services and reminds to restart.
    let (ok, out, err) = run_archive(
        &device,
        &first,
        &[
            "rollback",
            NAME,
            PATH,
            "--public-key",
            KEY_PATH,
            "--allow-services",
        ],
    )
    .await;
    assert!(ok, "{err}");
    assert!(out.contains(RESTART), "{out}");
    assert_eq!(logger_body(&device).await.as_deref(), Some(LOGGER.1));

    // Rolling back from a version with services to one without removes them and still warns.
    let plain = fixture_with_bytes("0.9.0", &developer, V1).archive();
    assert!(output(&device, &["remove", NAME]).await.0);
    assert!(
        run_archive(
            &device,
            &plain,
            &["install", PATH, "--public-key", KEY_PATH]
        )
        .await
        .0
    );
    assert!(
        run_archive(
            &device,
            &second,
            &[
                "upgrade",
                PATH,
                "--public-key",
                KEY_PATH,
                "--allow-services"
            ],
        )
        .await
        .0
    );
    let (ok, out, err) = run_archive(
        &device,
        &plain,
        &["rollback", NAME, PATH, "--public-key", KEY_PATH],
    )
    .await;
    assert!(ok, "{err}");
    assert!(out.contains(RESTART), "{out}");
    assert_eq!(logger_body(&device).await, None);
}
