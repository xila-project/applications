//! Python packages: a program and its library, with the rights of native code.
use super::*;

#[cfg(feature = "python-packages")]
const ARCHIVE: &str = "/temporary/python.xpk";
const PROGRAM: &str = "executables/main.py";
#[cfg(feature = "python-packages")]
const LIBRARY: &str = "executables/units/__init__.py";

fn python<'a>(version: &'a str, signer: &'a SigningKey) -> Fixture<'a> {
    Fixture {
        target: "micropython",
        program: PROGRAM,
        program_bytes: b"import units\n",
        ..Fixture::native(version, signer)
    }
}

#[cfg(feature = "python-packages")]
#[task::test]
async fn a_python_package_installs_with_its_library() {
    let device = Device::new().await;
    let developer = signer(1);
    let package = Fixture {
        services: &[(LIBRARY, "value = 1\n")],
        ..python("2.0.0", &developer)
    };
    let command = format!(
        "/applications/executables/python_application {}/{PROGRAM}",
        LAYOUT.bundle(NAME)
    );

    // From a file, then from a repository, which also has an older WebAssembly version.
    write(device.vfs, device.task, ARCHIVE, &package.archive()).await;
    let local = &["install", ARCHIVE, "--public-key", KEY_PATH][..];
    let mut registry = Registry::mount(&device).await;
    registry.publish(&[&Fixture::webassembly("1.0.0", &developer), &package]);
    for words in [local, &["install", NAME]] {
        let (succeeded, text, errors) = output(&device, words).await;
        assert!(succeeded, "{errors}");
        // The library is not a program.
        let (_, programs) = text.split_once("Start it with:\n").unwrap();
        assert_eq!(programs.trim_end(), command);
        assert_eq!(device.installed_version().await.as_deref(), Some("2.0.0"));
        assert_eq!(device.mode(PROGRAM).await, PROGRAM_MODE);
        assert_eq!(device.mode(LIBRARY).await, DATA_MODE);
        let (succeeded, _, errors) = output(&device, &["remove", NAME]).await;
        assert!(succeeded, "{errors}");
        assert!(device.is_clean().await);
    }
}

#[cfg(feature = "python-packages")]
#[task::test]
async fn a_python_package_that_cannot_work_is_refused() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let changed = |change: fn(&mut Fixture<'_>)| {
        let mut package = python("1.0.0", &developer);
        change(&mut package);
        package.archive()
    };
    for (archive, expected) in [
        (
            changed(|package| package.services = &[("services/main.json", "{}")]),
            "a device runs one Python script at a time",
        ),
        (
            changed(|package| package.capabilities = &["network.connect"]),
            "requests capabilities",
        ),
        (
            changed(|package| package.program = "executables/main"),
            "no bundled Python program",
        ),
        (
            changed(|package| package.program = LIBRARY),
            "no bundled Python program",
        ),
        // The execute permission of a program tells the runner that its package has this target.
        (
            changed(|package| package.target = WASM_TARGET),
            "no bundled WASI executable",
        ),
        (changed(|package| package.signer = None), "package rejected"),
    ] {
        let problem = device.install("install", &archive, KEY_PATH).await;
        let problem = problem.unwrap_err();
        assert!(problem.contains(expected), "{problem}");
        assert!(device.is_clean().await);
    }
}

#[cfg(feature = "python-packages")]
#[task::test]
async fn a_python_package_needs_the_signature_of_its_developer() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let signed = python("1.0.0", &developer);
    let unsigned = Fixture {
        signer: None,
        ..python("1.0.0", &developer)
    };
    for package_file in [&signed, &unsigned] {
        write(device.vfs, device.task, ARCHIVE, &package_file.archive()).await;
        let words = ["install", ARCHIVE, "--allow-untrusted"];
        let error = package(&mut device.standard, &words).await.unwrap_err();
        assert!(error.contains("use --public-key"), "{error}");
        assert_eq!(device.installed_version().await, None);
        assert!(device.is_clean().await);
    }
    let installed = device.install("install", &signed.archive(), KEY_PATH).await;
    installed.unwrap();
}

#[cfg(feature = "python-packages")]
#[task::test]
async fn a_python_file_of_a_webassembly_package_is_not_a_program() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let package = Fixture {
        services: &[(PROGRAM, "print(1)\n")],
        ..Fixture::webassembly("1.0.0", &developer)
    };
    let installed = device
        .install("install", &package.archive(), KEY_PATH)
        .await;
    installed.unwrap();
    assert_eq!(device.mode(PROGRAM).await, DATA_MODE);
}

/// A device without `python` refuses the package, from a repository before the download.
#[cfg(not(feature = "python-packages"))]
#[task::test]
async fn a_device_without_python_refuses_a_python_package() {
    let mut device = Device::new().await;
    let developer = signer(1);
    let package = python("1.0.0", &developer);
    let problem = device
        .install("install", &package.archive(), KEY_PATH)
        .await;
    let problem = problem.unwrap_err();
    assert!(
        problem.contains("it targets micropython, this device runs"),
        "{problem}"
    );

    let mut registry = Registry::mount(&device).await;
    registry.publish(&[&package]);
    let (status, _, errors) = status(&device, &["install", NAME]).await;
    assert_eq!(status, 6, "{errors}");
    assert!(
        errors.contains("not found for wasm32-wasip1 or"),
        "{errors}"
    );
    assert_eq!(registry.pages.lock().unwrap().archive_requests, 0);
    assert!(device.is_clean().await);
}
