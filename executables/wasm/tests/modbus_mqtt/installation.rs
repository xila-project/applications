//! The installation of the package, with the commands of its README.

use super::*;
use network_guest::GUEST;
use service_installation::{archive, boot, errors, mount_messages, prepare, shell, shut_down};

const INSTALL: &str = "package install /temporary/modbus-mqtt.xpk --public-key /temporary/package.pub --allow-services";
const HOME: &str = "/users/service.dev.xila.modbus-mqtt";
const README: &str = include_str!("../../../modbus_mqtt/README.md");
const SERVICE: &[u8] = include_bytes!("../../../modbus_mqtt/services/main.json");

/// Only the network right of its service file opens the TCP client to the user
/// of the service. This user must also read a configuration that root copied.
#[task::test]
async fn the_installed_service_reads_a_device_as_the_user_of_its_package() {
    const PORT: u16 = 51352;
    let (standard, task) = environment().await;
    let context = standard.context;
    mount_messages(context, task).await;
    prepare(context, task).await;
    let vfs = context.virtual_file_system;
    let mut module = Vec::new();
    File::read_from_path(vfs, task, GUEST, &mut module)
        .await
        .unwrap();
    vfs.remove(task, GUEST).await.unwrap();
    let program = ("executables/modbus_mqtt.wasm", &*module);

    // The installer refuses a right that the manifest does not declare, and a
    // service without the approval of the administrator.
    let path = "/temporary/modbus-mqtt.xpk";
    for (capabilities, options, expected) in [
        (&[][..], " --allow-services", "does not declare"),
        (&["network.connect"], "", "network rights: connect"),
    ] {
        let package = archive(
            "dev.xila.modbus-mqtt",
            "0.1.0",
            program,
            SERVICE,
            capabilities,
        );
        File::write_to_path(vfs, task, path, &package)
            .await
            .unwrap();
        let command = INSTALL.replace(" --allow-services", options);
        let problem = shell(context, task, &command).await.unwrap_err();
        assert!(problem.contains(expected), "{problem}");
    }
    assert!(README.contains(INSTALL));
    shell(context, task, INSTALL).await.unwrap();
    vfs.remove(task, path).await.unwrap();

    // The first boot creates the directory of the configuration.
    boot(context, task).await.0.join().await;
    let messages = errors(context, task).await;
    assert!(messages.contains(HOME), "{messages}");
    let meter = PORT + 1;
    let configuration = format!(
        r#"{{"broker": {{"host": "127.0.0.1", "port": {PORT}}}, "devices": [{{"name": "meter",
            "address": "127.0.0.1", "port": {meter}, "unit": 17, "registers": [
            {{"name": "voltage", "kind": "holding", "address": 0, "type": "u16", "scale": 0.1}}]}}]}}"#
    );
    let path = "/temporary/configuration.json";
    File::write_to_path(vfs, task, path, configuration.as_bytes())
        .await
        .unwrap();
    let target =
        format!("{HOME}/applications/dev.xila.modbus-mqtt/configuration/configuration.json");
    assert!(README.contains(&target));
    shell(context, task, &format!("cp {path} {target}"))
        .await
        .unwrap();

    let mut device = Meter::listen(context, meter).await;
    let mut broker = Broker::listen(context, PORT).await;
    let supervisor = boot(context, task).await;
    let meter = async {
        device.accept().await;
        device.serve(&[2301]).await;
    };
    let values = async {
        broker.accept_session(PORT).await;
        let (topic, _, retain) = publication(&mut broker).await;
        assert_eq!(topic, "homeassistant/sensor/modbus-meter/voltage/config");
        assert!(retain);
        expect_availability(&mut broker, "available").await;
        expect_value(&mut broker, "voltage", "230.1").await;
    };
    let limit = task::sleep(Duration::from_secs(20));
    if let Either::Second(()) = select(with_meter(meter, values), limit).await {
        panic!("no value: {}", errors(context, task).await);
    }
    shut_down(context, supervisor).await;
}
