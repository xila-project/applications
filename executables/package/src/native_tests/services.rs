//! Packages with services (`package-services`).

use super::*;
use xila::services;
use xila_package_manager::installation;

mod power_cuts;
mod supervisor;

const ARCHIVE: &str = "/temporary/package.xpk";
const ALLOWED: &str = "--allow-services";
const KEPT: &str = "earlier installation left in /users/service.example.xila.native";

const SENSOR: (&str, &str) = (
    "services/sensor.json",
    r#"{"executable":"@bundle/executables/hello","arguments":["@bundle/resources/a","@bundle"],"restart":"always"}"#,
);
const SENSOR_INSTALLED: &str = r#"{"executable":"/applications/bundles/example.xila.native/executables/hello","arguments":["/applications/bundles/example.xila.native/resources/a","@bundle"],"restart":"always"}"#;
const LOGGER: (&str, &str) = ("services/logger.json", r#"{"executable":"/logger"}"#);
const NEW_LOGGER: (&str, &str) = ("services/logger.json", r#"{"executable":"/new"}"#);
const CLEANER: (&str, &str) = ("services/cleaner.json", r#"{"executable":"/cleaner"}"#);

fn fixture<'a>(
    version: &'a str,
    signer: &'a SigningKey,
    services: &'a [(&'a str, &'a str)],
) -> Fixture<'a> {
    Fixture {
        services,
        ..Fixture::native(version, signer)
    }
}

/// Only a package for WebAssembly installs with `--allow-untrusted`.
fn webassembly_fixture<'a>(
    version: &'a str,
    signer: &'a SigningKey,
    services: &'a [(&'a str, &'a str)],
) -> Fixture<'a> {
    Fixture {
        services,
        ..Fixture::webassembly(version, signer)
    }
}

/// The entries of the directory of the services, with their contents.
async fn installed(device: &Device) -> Vec<(String, String)> {
    let mut storage = transaction::VirtualStorage::new(device.vfs, device.task);
    let mut entries = Vec::new();
    for name in storage.list(services::DIRECTORY.as_str()).await.unwrap() {
        let path = format!("{}/{name}", services::DIRECTORY.as_str());
        let bytes = storage.read(&path, 1024).await;
        // An entry without attributes, after a power cut, has no contents.
        let bytes = bytes.ok().flatten().unwrap_or_default();
        entries.push((name, String::from_utf8(bytes).unwrap()));
    }
    entries.sort();
    entries
}

/// What [`installed`] returns for `NAME` with these services.
fn expected(services: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut entries: Vec<_> = services
        .iter()
        .map(|(path, contents)| {
            let name = path.strip_prefix("services/").unwrap();
            let contents = if *path == SENSOR.0 {
                SENSOR_INSTALLED
            } else {
                contents
            };
            (format!("{NAME}.{name}"), contents.to_string())
        })
        .collect();
    entries.sort();
    entries
}

async fn run(device: &Device, archive: &[u8], words: &[&str]) -> Result<String, String> {
    write(device.vfs, device.task, ARCHIVE, archive).await;
    let (succeeded, output, errors) = output(device, words).await;
    if succeeded { Ok(output) } else { Err(errors) }
}

/// Make the home of the services, as the supervisor does at the first start.
async fn make_home(device: &Device) {
    let home = format!("/users/service.{NAME}");
    device
        .vfs
        .create_directory(device.task, &home.as_str())
        .await
        .unwrap();
}

const INSTALL: [&str; 4] = ["install", ARCHIVE, "--public-key", KEY_PATH];
const UPGRADE: [&str; 4] = ["upgrade", ARCHIVE, "--public-key", KEY_PATH];

fn allowed(command: [&'static str; 4]) -> Vec<&'static str> {
    [&command[..], &[ALLOWED]].concat()
}

#[task::test]
async fn a_service_needs_the_approval_of_the_administrator() {
    let device = Device::new().await;
    let developer = signer(1);
    let archive = fixture("1.0.0", &developer, &[SENSOR, LOGGER]).archive();

    let problem = run(&device, &archive, &INSTALL).await.unwrap_err();
    let sensor = r#"
  "example.xila.native.sensor": "/applications/bundles/example.xila.native/executables/hello" ["/applications/bundles/example.xila.native/resources/a", "@bundle"], network rights: none
"#;
    let logger = "\n  \"example.xila.native.logger\": \"/logger\" [], network rights: none\n";
    let user = "as a user of their own with the home /users/service.example.xila.native";
    let clients = "None of them can use the network clients of the device.\n";
    let native = "A native program can take full control of the device.";
    for part in [user, sensor, logger, clients, native, ALLOWED] {
        assert!(problem.contains(part), "{problem}");
    }
    assert!(device.is_clean().await);
    assert_eq!(installed(&device).await, []);

    let output = run(&device, &archive, &allowed(INSTALL)).await.unwrap();
    assert!(output.contains(user), "{output}");
    assert!(output.contains(sensor.trim_end()), "{output}");
    assert_eq!(installed(&device).await, expected(&[SENSOR, LOGGER]));
    run(&device, &[], &["remove", NAME]).await.unwrap();
    assert_eq!(installed(&device).await, []);

    // The supervisor makes the home at the first start, and a removal keeps it.
    assert!(!output.contains(KEPT), "{output}");
    make_home(&device).await;
    let problem = run(&device, &archive, &INSTALL).await.unwrap_err();
    let output = run(&device, &archive, &allowed(INSTALL)).await.unwrap();
    for text in [problem, output] {
        assert!(text.contains(KEPT), "{text}");
    }
}

/// The rights belong to the user of the package, so one service gives the
/// network clients to all of them.
#[task::test]
async fn the_network_clients_and_the_control_of_a_package_are_shown() {
    let device = Device::new().await;
    let runtime = "/applications/executables/wasm";
    let native = "native program can take full control";
    let none = "None of them can use the network clients";
    for (first, second, right, clients, is_native) in [
        (runtime, runtime, "", none, false),
        (
            runtime,
            runtime,
            r#""connect""#,
            "All of them can use the HTTP, HTTPS, MQTT and TCP clients",
            false,
        ),
        // The name of a file does not show its format.
        (runtime, "/a.wasm", "", none, true),
    ] {
        let first = format!(r#"{{"executable":"{first}"}}"#);
        let second = format!(r#"{{"executable":"{second}","network":[{right}]}}"#);
        let (developer, services) = (signer(1), [(LOGGER.0, &*first), (CLEANER.0, &*second)]);
        let mut fixture = fixture("1.0.0", &developer, &services);
        fixture.capabilities = &["network.connect"];
        let archive = fixture.archive();
        let problem = run(&device, &archive, &INSTALL).await.unwrap_err();
        assert!(problem.contains(clients), "{problem}");
        assert_eq!(problem.contains(native), is_native, "{problem}");
    }
}

#[task::test]
async fn a_newer_version_keeps_the_approval_of_the_same_services_and_rights() {
    let device = Device::new().await;
    let developer = signer(1);
    let version = |version: &str, services: &[(&str, &str)]| {
        let mut fixture = fixture(version, &developer, services);
        fixture.capabilities = &["network.connect", "network.listen"];
        // An archive without a service cannot declare them.
        if services.is_empty() {
            fixture.capabilities = &[];
        }
        fixture.archive()
    };
    let path = LOGGER.0;
    let connect = (path, r#"{"executable":"/a","network":["connect"]}"#);
    let more = (
        path,
        r#"{"executable":"/a","arguments":["\u001b[2J"],"network":["connect","listen"]}"#,
    );
    let install = version("1.0.0", &[SENSOR, connect]);
    run(&device, &install, &allowed(INSTALL)).await.unwrap();

    // A new service or a new right needs the option again. The message shows
    // it, and a control character does not reach the terminal.
    let line = r#"logger": "/a" ["\u{1b}[2J"], network rights: connect listen"#;
    for (services, shown) in [
        (&[SENSOR, connect, CLEANER][..], r#"cleaner": "/cleaner" ["#),
        (&[SENSOR, more], line),
    ] {
        let archive = version("2.0.0", services);
        let problem = run(&device, &archive, &UPGRADE).await.unwrap_err();
        assert!(problem.contains(ALLOWED), "{problem}");
        assert!(problem.contains(shown), "{problem}");
        assert_eq!(status(&device, &UPGRADE).await.0, 7);
        assert_eq!(installed(&device).await, expected(&[SENSOR, connect]));
    }
    let archive = version("2.0.0", &[SENSOR, more]);
    run(&device, &archive, &allowed(UPGRADE)).await.unwrap();
    assert_eq!(installed(&device).await, expected(&[SENSOR, more]));

    // The same services with fewer rights, then fewer services. The home that
    // the supervisor made has the data of these services.
    make_home(&device).await;
    for (number, services) in [
        ("3.0.0", &[SENSOR, connect][..]),
        ("4.0.0", &[SENSOR, NEW_LOGGER]),
        ("5.0.0", &[NEW_LOGGER]),
    ] {
        let output = run(&device, &version(number, services), &UPGRADE).await;
        assert!(!output.unwrap().contains(KEPT));
        assert_eq!(installed(&device).await, expected(services));
    }

    // An older version can have a service with a known defect.
    let older = version("4.0.0", &[NEW_LOGGER]);
    let downgrade = [&UPGRADE[..], &["--allow-downgrade"]].concat();
    let problem = run(&device, &older, &UPGRADE).await.unwrap_err();
    assert!(problem.contains("not newer"), "{problem}");
    let problem = run(&device, &older, &downgrade).await.unwrap_err();
    assert!(problem.contains(ALLOWED), "{problem}");
    assert_eq!(installed(&device).await, expected(&[NEW_LOGGER]));
    let downgrade = [&downgrade[..], &[ALLOWED]].concat();
    run(&device, &older, &downgrade).await.unwrap();

    // A version without services removes them, and the approval with them.
    run(&device, &version("6.0.0", &[]), &UPGRADE)
        .await
        .unwrap();
    assert_eq!(installed(&device).await, []);
    let archive = version("7.0.0", &[NEW_LOGGER]);
    let problem = run(&device, &archive, &UPGRADE).await.unwrap_err();
    assert!(problem.contains(ALLOWED), "{problem}");
    // The data can come from another publisher, before version 6.0.0.
    assert!(problem.contains(KEPT), "{problem}");
    assert_eq!(device.installed_version().await.as_deref(), Some("6.0.0"));
}

/// The administrator approved a WebAssembly service with the limits of its
/// runtime, so a native program in its place needs the option again.
#[task::test]
async fn an_upgrade_to_a_native_service_needs_an_approval() {
    let device = Device::new().await;
    let developer = signer(1);
    let version = |version: &str, service| fixture(version, &developer, &[service]).archive();
    let module = (
        LOGGER.0,
        r#"{"executable":"/applications/executables/wasm","arguments":["/a.wasm"]}"#,
    );
    let other_module = (
        LOGGER.0,
        r#"{"executable":"/applications/executables/wasm","arguments":["/b.wasm"]}"#,
    );
    let archive = version("1.0.0", module);
    run(&device, &archive, &allowed(INSTALL)).await.unwrap();
    run(&device, &version("2.0.0", other_module), &UPGRADE)
        .await
        .unwrap();
    assert_eq!(installed(&device).await, expected(&[other_module]));

    let archive = version("3.0.0", LOGGER);
    let problem = run(&device, &archive, &UPGRADE).await.unwrap_err();
    let native = "A native program can take full control of the device.";
    for part in [ALLOWED, native] {
        assert!(problem.contains(part), "{problem}");
    }
    assert_eq!(installed(&device).await, expected(&[other_module]));
    assert_eq!(device.installed_version().await.as_deref(), Some("2.0.0"));
    run(&device, &archive, &allowed(UPGRADE)).await.unwrap();
    assert_eq!(installed(&device).await, expected(&[LOGGER]));

    // The approval of a native service stays, also for a module.
    for (number, service) in [("4.0.0", NEW_LOGGER), ("5.0.0", module)] {
        run(&device, &version(number, service), &UPGRADE)
            .await
            .unwrap();
        assert_eq!(installed(&device).await, expected(&[service]));
    }
}

#[task::test]
async fn an_unauthenticated_package_needs_the_approval_each_time() {
    let device = Device::new().await;
    let developer = signer(1);
    let first = webassembly_fixture("1.0.0", &developer, &[LOGGER]).archive();
    let install = ["install", ARCHIVE, "--allow-untrusted", ALLOWED];
    run(&device, &first, &install).await.unwrap();
    let second = webassembly_fixture("2.0.0", &developer, &[NEW_LOGGER]).archive();
    // Without a pinned key, nothing ties the new version to the first one.
    let untrusted = ["upgrade", ARCHIVE, "--allow-untrusted"];
    for upgrade in [&untrusted[..], &UPGRADE] {
        let problem = run(&device, &second, upgrade).await.unwrap_err();
        assert!(problem.contains(ALLOWED), "{problem}");
        assert_eq!(installed(&device).await, expected(&[LOGGER]));
    }
    run(&device, &second, &allowed(UPGRADE)).await.unwrap();
    assert_eq!(installed(&device).await, expected(&[NEW_LOGGER]));
}

/// Remove the service files, as a package has that no administrator approved.
async fn disable_services(device: &Device) {
    let mut storage = transaction::VirtualStorage::new(device.vfs, device.task);
    for (name, _) in installed(device).await {
        let path = format!("{}/{name}", services::DIRECTORY.as_str());
        storage.remove(&path).await.unwrap();
    }
}

/// A change that fails gives back the files that were there before it, and
/// nothing from the bundle.
#[task::test]
async fn a_failed_change_enables_no_service() {
    let device = Device::new().await;
    let (developer, other) = (signer(1), signer(2));
    let first = fixture("1.0.0", &developer, &[SENSOR, LOGGER]).archive();
    let second = fixture("2.0.0", &developer, &[SENSOR, CLEANER]).archive();
    let foreign = webassembly_fixture("2.0.0", &other, &[CLEANER]).archive();
    let untrusted = ["install", ARCHIVE, "--allow-untrusted", ALLOWED];
    run(&device, &first, &allowed(INSTALL)).await.unwrap();
    disable_services(&device).await;
    let edited = (
        format!("{NAME}.logger.json"),
        r#"{"executable":"/edited"}"#.to_string(),
    );
    for services in [&[][..], core::slice::from_ref(&edited)] {
        for (name, contents) in services {
            let path = format!("{}/{name}", services::DIRECTORY.as_str());
            write(device.vfs, device.task, &path, contents.as_bytes()).await;
        }
        for (archive, command) in [
            (&second, &allowed(INSTALL)[..]),
            (&first, &allowed(UPGRADE)),
            (&foreign, &untrusted),
        ] {
            run(&device, archive, command).await.unwrap_err();
            assert_eq!(installed(&device).await, services, "{command:?}");
        }
    }
}

#[task::test]
async fn an_invalid_service_or_an_undeclared_right_is_refused() {
    let device = Device::new().await;
    let developer = signer(1);
    let connect = r#"{"executable":"/a","network":["connect"]}"#;
    let long = format!(
        r#"{{"executable":"@bundle/a","arguments":["{}"]}}"#,
        "a".repeat(450)
    );
    let path = "services/sensor.json";
    let long_name = format!("services/{}.json", "a".repeat(65));
    let cases: [(&str, &str, &[&str], &str); 10] = [
        (path, "{", &[], "not valid"),
        (path, r#"{"executable":"relative"}"#, &[], "not valid"),
        (path, &long, &[], "not valid"),
        ("services/a.b.json", LOGGER.1, &[], "has a period"),
        ("services/.json", LOGGER.1, &[], "is empty"),
        (&long_name, LOGGER.1, &[], "is too long"),
        (path, connect, &[], "does not declare"),
        (path, connect, &["network.listen"], "does not declare"),
        (path, LOGGER.1, &["camera"], "requests capabilities"),
        // Without a service, no option approves the capability.
        (
            "services/readme.txt",
            "",
            &["network.connect"],
            "requests capabilities",
        ),
    ];
    for (path, contents, capabilities, message) in cases {
        let services = [(path, contents)];
        let mut fixture = fixture("1.0.0", &developer, &services);
        fixture.capabilities = capabilities;
        let archive = fixture.archive();
        let problem = run(&device, &archive, &allowed(INSTALL)).await.unwrap_err();
        assert!(problem.contains(message), "{contents}: {problem}");
        assert!(device.is_clean().await);
        assert_eq!(installed(&device).await, []);
    }
    let services = [(path, connect)];
    let mut fixture = fixture("1.0.0", &developer, &services);
    fixture.capabilities = &["network.connect"];
    let archive = fixture.archive();
    run(&device, &archive, &allowed(INSTALL)).await.unwrap();
}

/// The state after an upgrade that failed before it wrote the new services: the
/// bundle has version 2.0.0 and the files of version 1.0.0 are set aside.
async fn interrupted_upgrade(developer: &SigningKey) -> (Device, Vec<(String, String)>) {
    let device = Device::new().await;
    for (version, service, command) in [
        ("1.0.0", LOGGER, allowed(INSTALL)),
        ("2.0.0", NEW_LOGGER, allowed(UPGRADE)),
    ] {
        let archive = fixture(version, developer, &[service]).archive();
        run(&device, &archive, &command).await.unwrap();
    }
    let mut storage = transaction::VirtualStorage::new(device.vfs, device.task);
    let origin = installation::origin(&mut storage, &transaction::LAYOUT, NAME)
        .await
        .unwrap()
        .unwrap();
    disable_services(&device).await;
    let state = alloc::vec![
        (format!("{NAME}.logger.json.previous"), LOGGER.1.to_string()),
        (format!("{NAME}.pending"), origin.archive_sha256),
    ];
    for (name, contents) in &state {
        let path = format!("{}/{name}", services::DIRECTORY.as_str());
        write(device.vfs, device.task, &path, contents.as_bytes()).await;
    }
    (device, state)
}

/// A later change must not take the files of the old version for the ones of the
/// installed version.
#[task::test]
async fn a_change_waits_for_the_recovery_of_the_services() {
    let developer = signer(1);
    let (device, state) = interrupted_upgrade(&developer).await;
    // The recovery fails while it cannot read the service of the bundle.
    let service = format!("{}/{}", transaction::LAYOUT.bundle(NAME), NEW_LOGGER.0);
    write(device.vfs, device.task, &service, b"{").await;
    for services in [&[][..], &[CLEANER]] {
        let archive = fixture("3.0.0", &developer, services).archive();
        let problem = run(&device, &archive, &allowed(UPGRADE)).await.unwrap_err();
        assert!(problem.contains("not valid"), "{problem}");
        assert!(problem.contains("sudo package remove"), "{problem}");
        assert_eq!(device.installed_version().await.as_deref(), Some("2.0.0"));
        assert_eq!(installed(&device).await, state);
    }
    // A removal does not need the services.
    run(&device, &[], &["remove", NAME]).await.unwrap();
    assert_eq!(installed(&device).await, []);

    let (device, _) = interrupted_upgrade(&developer).await;
    let archive = fixture("3.0.0", &developer, &[]).archive();
    run(&device, &archive, &UPGRADE).await.unwrap();
    assert_eq!(installed(&device).await, []);
}

#[task::test]
async fn an_origin_that_cannot_be_read_keeps_the_marker() {
    let (device, state) = interrupted_upgrade(&signer(1)).await;
    let path = transaction::LAYOUT.origin(NAME);
    let mut storage = transaction::VirtualStorage::new(device.vfs, device.task);
    let origin = storage.read(&path, 4096).await.unwrap().unwrap();
    write(device.vfs, device.task, &path, b"{").await;
    // The command to repair the package must not end with a success.
    let (status, report, errors) = status(&device, &["recover"]).await;
    assert_eq!(status, 1, "{report}");
    assert!(errors.contains("cannot recover the services"), "{errors}");
    // Another command only reports the problem.
    let report = run(&device, &[], &["remove", "example.xila.other"]).await;
    let report = report.unwrap_err();
    assert!(!report.contains("recover the services"), "{report}");
    assert_eq!(installed(&device).await, state);

    write(device.vfs, device.task, &path, &origin).await;
    run(&device, &[], &["recover"]).await.unwrap();
    assert_eq!(installed(&device).await, expected(&[NEW_LOGGER]));
}

#[task::test]
async fn an_interrupted_change_of_services_is_reported_and_recovered() {
    let device = Device::new().await;
    let marker = format!("{}/{NAME}.pending", services::DIRECTORY.as_str());
    write(device.vfs, device.task, &marker, b"").await;
    let (_, _, errors) = output(&device, &["list"]).await;
    assert!(errors.contains("sudo package recover"), "{errors}");
    for expected in [
        "Recovered the services of example.xila.native",
        "Nothing to recover",
    ] {
        let output = run(&device, &[], &["recover"]).await.unwrap();
        assert!(output.contains(expected), "{output}");
    }
}
