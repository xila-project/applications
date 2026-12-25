//! The demonstration for a buyer, without a board: install the package, start
//! the services as at a boot, update the package, and add a faulty service.
//! The commands are the ones of the README, in the Xila shell as root.

use super::*;
use core::convert::Infallible;
use embassy_futures::select::{Either, select};
use service_installation::{archive, boot, prepare, shell, shut_down, take_program, with_limit};
use xila::services::MAXIMUM_RESTARTS;

const NAME: &str = "dev.xila.sensor-node";
const PROGRAM: &str = "executables/sensor_node.wasm";
const SERVICE: &[u8] = include_bytes!("../../../sensor_node/services/main.json");
const README: &str = include_str!("../../../sensor_node/README.md");
const ARCHIVE: &str = "/temporary/sensor-node.xpk";
const INSTALL: &str = "package install --allow-services --public-key /temporary/package.pub /temporary/sensor-node.xpk";
const UPGRADE: &str =
    "package upgrade --public-key /temporary/package.pub /temporary/sensor-node.xpk";
const COPY_CONFIGURATION: &str = "cp /temporary/configuration.json /users/service.dev.xila.sensor-node/applications/dev.xila.sensor-node/configuration/configuration.json";
const REMOVE_CONFIGURATION: &str = "rm /temporary/configuration.json";

/// Copies a package to the device and runs a command of the README.
async fn package(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    archive: &[u8],
    command: &str,
) {
    assert!(README.contains(command));
    let vfs = context.virtual_file_system;
    File::write_to_path(vfs, task, ARCHIVE, archive)
        .await
        .unwrap();
    shell(context, task, command).await.unwrap();
    vfs.remove(task, ARCHIVE).await.unwrap();
}

/// Accepts the session of the service. Returns the version that Home Assistant
/// shows.
async fn appear(broker: &mut Broker, port: u16) -> String {
    accept(broker, port).await;
    let (topic, payload, retain) = next(broker).await;
    assert_eq!(
        topic,
        format!("homeassistant/switch/xila-{NODE}/light/config")
    );
    assert!(retain);
    expect(broker, "availability", "online", true).await;
    expect(broker, "light", "OFF", false).await;
    let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
    payload["device"]["sw_version"].as_str().unwrap().into()
}

/// Answers the service while the test does something else. The service can only
/// repeat its state.
async fn serve(broker: &mut Broker) -> Infallible {
    loop {
        expect(broker, "light", "ON", false).await;
    }
}

#[task::test]
async fn the_demonstration_runs_from_the_installation_to_a_faulty_service() {
    const PORT: u16 = 51349;
    let (context, task, board) = environment([]).await;
    prepare(context, task).await;
    let vfs = context.virtual_file_system;
    let module = take_program(context, task).await;

    // 1. The service needs the approval of the administrator.
    let first = archive(
        NAME,
        "0.1.0",
        (PROGRAM, &module),
        SERVICE,
        &["network.connect"],
    );
    File::write_to_path(vfs, task, ARCHIVE, &first)
        .await
        .unwrap();
    let without_approval = INSTALL.replace("--allow-services ", "");
    let problem = shell(context, task, &without_approval).await;
    assert!(problem.unwrap_err().contains("--allow-services"));
    package(context, task, &first, INSTALL).await;
    drop(first);

    // 2. The first boot creates the directory of the configuration. The
    // supervisor ends, because the service has no configuration.
    let first_boot = boot(context, task).await.0.join();
    with_limit(context, task, first_boot).await;
    let messages = errors(context, task).await;
    let starts = usize::from(MAXIMUM_RESTARTS) + 1;
    assert_eq!(
        messages.matches("sensor_node: ").count(),
        starts,
        "{messages}"
    );
    let entries = r#""outputs": [{"name": "light", "line": "pin1"}]"#;
    let path = "/temporary/configuration.json";
    write_configuration(context, task, path, PORT, entries).await;
    for command in [COPY_CONFIGURATION, REMOVE_CONFIGURATION] {
        assert!(README.contains(command));
        shell(context, task, command).await.unwrap();
    }

    // 3. The new program differs in the text of its version.
    let mut new = module.clone();
    for start in 0..new.len() {
        if new[start..].starts_with(b"0.1.0") {
            new[start + 2] = b'2';
        }
    }
    let second = archive(
        NAME,
        "0.2.0",
        (PROGRAM, &new),
        SERVICE,
        &["network.connect"],
    );

    let update = async {
        // 4. The device appears, and a command moves the output.
        let mut broker = Broker::listen(context, PORT).await;
        let supervisor = boot(context, task).await;
        assert_eq!(appear(&mut broker, PORT).await, "0.1.0");
        command(&mut broker, 0, "light", "ON").await;
        expect(&mut broker, "light", "ON", false).await;
        assert_eq!(board.state(1), HIGH);

        // The update needs no new firmware and no new approval. The old program
        // runs without a change until the restart.
        let upgrade = package(context, task, &second, UPGRADE);
        let Either::First(()) = select(upgrade, serve(&mut broker)).await;
        assert_eq!(board.state(1), HIGH);
        command(&mut broker, 0, "light", "OFF").await;
        expect(&mut broker, "light", "OFF", false).await;
        assert_eq!(board.state(1), LOW);
        broker.close().await;
        shut_down(context, supervisor).await;
        // The line is free, as after a crash of the service.
        assert_eq!(board.state(1), RELEASED);
    };
    with_limit(context, task, update).await;
    drop(second);

    // 5. Another package has a service that fails at each start.
    let faulty = wat::parse_str(
        r#"(module
            (import "wasi_snapshot_preview1" "fd_write"
                (func $write (param i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "\08\00\00\00\07\00\00\00faulty\0a")
            (func (export "_start")
                (drop (call $write (i32.const 2) (i32.const 0) (i32.const 1) (i32.const 16)))
                unreachable))"#,
    );
    let service = br#"{"executable": "/applications/executables/wasm",
        "arguments": ["@bundle/executables/faulty.wasm"]}"#;
    let program = ("executables/faulty.wasm", &*faulty.unwrap());
    let faulty = archive("dev.xila.faulty", "0.1.0", program, service, &[]);
    package(context, task, &faulty, INSTALL).await;

    let failures = async {
        let mut broker = Broker::listen(context, PORT).await;
        let supervisor = boot(context, task).await;
        assert_eq!(appear(&mut broker, PORT).await, "0.2.0");
        // The supervisor starts the faulty service again after 1, 2, 4, 8 and 16
        // units. The Sensor Node answers during this time and after it.
        let begin = Instant::now();
        let mut messages = String::new();
        let mut is_on = false;
        let (mut answers_between, mut answers_after) = (0, 0);
        while answers_after < 10 {
            assert!(begin.elapsed() < Duration::from_secs(45), "{messages}");
            is_on = !is_on;
            let payload = if is_on { "ON" } else { "OFF" };
            command(&mut broker, 0, "light", payload).await;
            expect(&mut broker, "light", payload, false).await;
            messages += &errors(context, task).await;
            let count = messages.matches("faulty\n").count();
            answers_between += usize::from((2..starts).contains(&count));
            answers_after += usize::from(count >= starts);
        }
        assert_ne!(answers_between, 0);
        assert_eq!(messages.matches("faulty\n").count(), starts, "{messages}");
        shut_down(context, supervisor).await;
    };
    with_limit(context, task, failures).await;
}
