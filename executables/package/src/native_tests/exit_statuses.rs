//! The exit status of the command for each kind of problem (decision record 0107).

use super::*;
use registry_files::{ARCHIVE, FILES, copy};

const LOCAL: [&str; 4] = ["install", ARCHIVE, "--public-key", KEY_PATH];

async fn check(device: &Device, expected: usize, words: &[&str]) -> String {
    let (status, _, errors) = status(device, words).await;
    assert_eq!(status, expected, "{words:?}: {errors}");
    errors
}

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
    // The value 1 is a suite that the device knows, 9 is a later one.
    for (expected, signature_bytes) in [
        (5, [1; 65].as_slice()),
        (5, &[1]),
        (6, &[9]),
        (6, &[9; 2421]),
    ] {
        write(device.vfs, device.task, &signature, signature_bytes).await;
        let (status, _, errors) = status(&device, &["upgrade", ARCHIVE, install[2], FILES]).await;
        assert_eq!(status, expected, "{errors}");
    }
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

/// The registry selects the reason, which can have the words of another problem.
#[task::test]
async fn the_reason_of_a_withdrawal_does_not_select_the_status() {
    let device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let developer = signer(1);
    let release = Fixture::native("1.0.0", &developer);
    write(device.vfs, device.task, ARCHIVE, &release.archive()).await;
    registry.withdrawn = alloc::vec![(NAME, "1.0.0")];
    for reason in [
        "unsafe parser",
        "the signing key expired",
        "corrupts data while another application is running",
        "starts a miner at each boot",
        "No space left on small boards after the update",
        "not enough memory on small boards",
    ] {
        registry.withdrawal_reason = reason;
        registry.publish(&[&release]);
        for package in [format!("{NAME}@1.0.0").as_str(), ARCHIVE] {
            let errors = check(&device, 5, &["install", package]).await;
            assert!(errors.contains(reason), "{errors}");
        }
    }
}

/// The server of the registry writes the address of a redirect.
#[task::test]
async fn an_address_cannot_select_a_status() {
    let device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let developer = signer(1);
    registry.publish(&[&Fixture::native("1.0.0", &developer)]);
    for location in [
        "ftp://a at each boot",
        "ftp://a rejected: b",
        "ftp://a No space left on device",
        "https://other.example/a is running",
        "/a is running",
        "ftp://a/UnsupportedSuite",
        "https://other.example/UnsupportedSuite",
    ] {
        let head = format!("HTTP/1.1 302 Found\r\nLocation: {location}\r\n\r\n");
        registry.pages.lock().unwrap().redirected = Some(("/index.json", head.leak().as_bytes()));
        check(&device, 1, &["install", NAME]).await;
    }
}

/// The firmware is older than the file, so an update of the firmware helps.
#[task::test]
async fn a_file_of_a_later_version_has_the_status_of_an_update() {
    let device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let developer = signer(1);
    let format = Fixture {
        later_format: true,
        ..Fixture::native("1.0.0", &developer)
    };
    let suite = Fixture {
        suite: 9,
        ..Fixture::native("1.0.0", &developer)
    };
    for fixture in [&format, &suite] {
        write(device.vfs, device.task, ARCHIVE, &fixture.archive()).await;
        registry.publish(&[fixture]);
        copy(&device, &registry).await;
        check(&device, 6, &LOCAL).await;
        check(&device, 6, &["install", ARCHIVE, "--registry-files", FILES]).await;
        check(&device, 6, &["install", NAME]).await;
        assert!(device.is_clean().await);
    }

    // The public key of a later suite.
    const LATER_KEY: &str = "/temporary/later.pub";
    write(device.vfs, device.task, LATER_KEY, &[9; 33]).await;
    check(&device, 6, &["install", ARCHIVE, LOCAL[2], LATER_KEY]).await;

    let release = Fixture::native("1.0.0", &developer);
    for (path, domain, by) in [(ROOT_PATH, ROOT_DOMAIN, 7), (INDEX_PATH, INDEX_DOMAIN, 9)] {
        let url = format!("{REGISTRY}/{path}");
        let signature_url = format!("{url}{SIGNATURE_SUFFIX}");
        // The suite of the signature. The second one is longer than the known ones.
        for signature in [[9; 65].as_slice(), &[2; 2421]] {
            registry.publish(&[&release]);
            registry
                .pages
                .lock()
                .unwrap()
                .files
                .insert(signature_url.clone(), signature.to_vec());
            check(&device, 6, &["install", NAME]).await;
        }
        registry.publish(&[&release]);
        {
            let files = &mut registry.pages.lock().unwrap().files;
            let document = later_format(core::str::from_utf8(&files[&url]).unwrap());
            let signature = sign(&signer(by), domain, document.as_bytes());
            files.insert(url, document.into_bytes());
            files.insert(signature_url, signature);
        }
        check(&device, 6, &["install", NAME]).await;
    }
    assert_eq!(device.installed_version().await, None);
}

/// A key of a later suite needs an update, and a damaged key does not.
#[task::test]
async fn a_key_of_a_later_suite_has_the_status_of_an_update() {
    let device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let developer = signer(1);
    let release = Fixture::native("1.0.0", &developer);
    let entry_path = xila_package_manager::trust::entry_path(NAME, "1.0.0");
    let key = |signer: &SigningKey| xila_package_manifest::encode_public_key(&public_key(signer));
    for (new, expected) in [("future-suite:AAAA", 6), ("ed25519:AAAA", 5)] {
        for (path, domain, by, old) in [
            (ROOT_PATH, ROOT_DOMAIN, 7, key(&signer(9))),
            (&*entry_path, ENTRY_DOMAIN, 9, key(&developer)),
        ] {
            registry.publish(&[&release]);
            {
                let files = &mut registry.pages.lock().unwrap().files;
                let mut put = |path: &str, document: String, domain: &[u8], by: u8| {
                    let signature = sign(&signer(by), domain, document.as_bytes());
                    let url = format!("{REGISTRY}/{path}");
                    files.insert(format!("{url}{SIGNATURE_SUFFIX}"), signature);
                    files.insert(url, document.into_bytes()).unwrap()
                };
                let document = String::from_utf8(put(path, String::new(), domain, by)).unwrap();
                let changed = document.replacen(&old, new, 1);
                assert_ne!(changed, document);
                let listed = describe(path, changed.as_bytes());
                put(path, changed, domain, by);
                if path != ROOT_PATH {
                    let index = put(INDEX_PATH, String::new(), INDEX_DOMAIN, 9);
                    let mut index = xila_package_manifest::decode_index(&index).unwrap();
                    let file = index.files.iter_mut().find(|file| file.path == path);
                    let file = file.unwrap();
                    (file.sha256, file.size) = (listed.sha256, listed.size);
                    let index = xila_package_manifest::encode_index(&index).unwrap();
                    put(INDEX_PATH, index, INDEX_DOMAIN, 9);
                }
            }
            check(&device, expected, &["install", NAME]).await;
            assert!(device.is_clean().await);
        }
    }
}

/// The device had a later firmware when it installed the package.
#[task::test]
async fn an_installed_key_of_a_later_suite_has_the_status_of_an_update() {
    let device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let developer = signer(1);
    registry.publish(&[&Fixture::native("1.0.0", &developer)]);
    check(&device, 0, &["install", NAME]).await;
    registry.publish(&[&Fixture::native("2.0.0", &developer)]);
    let path = LAYOUT.origin(NAME);
    let mut storage = transaction::VirtualStorage::new(device.vfs, device.task);
    let record = storage.read(&path, 8192).await.unwrap().unwrap();
    let record = String::from_utf8(record).unwrap();
    let key = xila_package_manifest::encode_public_key(&public_key(&developer));
    for (new, expected) in [("future-suite:AAAA", 6), ("ed25519:AAAA", 1)] {
        let changed = record.replacen(&key, new, 1);
        assert_ne!(changed, record);
        write(device.vfs, device.task, &path, changed.as_bytes()).await;
        check(&device, expected, &["upgrade", NAME]).await;
    }
}

#[task::test]
async fn a_cut_or_damaged_archive_is_refused() {
    let device = Device::new().await;
    let archive = Fixture::native("1.0.0", &signer(1)).archive();
    // Each block, and a cut inside each block.
    for length in (0..archive.len()).step_by(256) {
        write(device.vfs, device.task, ARCHIVE, &archive[..length]).await;
        check(&device, 5, &LOCAL).await;
        assert!(device.is_clean().await);
    }
    // A file that is no archive, and a damaged header.
    write(device.vfs, device.task, ARCHIVE, &[b'a'; 1024]).await;
    check(&device, 5, &LOCAL).await;
    check(&device, 5, &["install", ARCHIVE]).await;
    let mut damaged = archive;
    damaged[0] = 0xff;
    write(device.vfs, device.task, ARCHIVE, &damaged).await;
    check(&device, 5, &LOCAL).await;
}

#[task::test]
async fn a_failed_recovery_has_its_status() {
    let device = Device::new().await;
    write(device.vfs, device.task, transaction::JOURNAL, b"{").await;
    for words in [&["recover"][..], &["remove", NAME]] {
        check(&device, 3, words).await;
    }
}

/// A missing file of the registry on the device: get the files again.
#[task::test]
async fn a_missing_registry_file_has_its_status() {
    let device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    let developer = signer(1);
    let release = Fixture::native("1.0.0", &developer);
    registry.publish(&[&release]);
    write(device.vfs, device.task, ARCHIVE, &release.archive()).await;
    copy(&device, &registry).await;
    let missing = format!("{FILES}/{INDEX_PATH}");
    let path = Path::from_str(&missing);
    device.vfs.remove(device.task, path).await.unwrap();
    check(&device, 4, &["install", ARCHIVE, "--registry-files", FILES]).await;
}
