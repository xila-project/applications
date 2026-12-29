//! Runs the Sensor Node with virtual GPIO lines, a simulated one-wire bus and a
//! scripted broker on the loopback interface.
#![cfg(all(
    feature = "engine_wasmi",
    not(feature = "memory_64"),
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]

#[allow(dead_code, reason = "only the test of the client uses all its items")]
#[path = "support/mqtt_broker.rs"]
mod mqtt_broker;
#[path = "support/network_guest.rs"]
mod network_guest;
#[path = "support/service_installation.rs"]
mod service_installation;
#[path = "support/virtual_board.rs"]
mod virtual_board;

#[path = "sensor_node/demonstration.rs"]
mod demonstration;

use core::time::Duration;
use drivers_peripherals::{DeviceClass, gpio::GpioHandle, one_wire::OneWireHandle};
use mqtt_broker::{Broker, PUBLISH, RETAIN, publication};
use peripherals::{
    gpio::LineId,
    one_wire::{MockBus, MockDevice, RomCode, crc8},
};
use service_installation::{errors, mount_messages, standard};
use std::time::Instant;
use virtual_board::{Board, Fault, HIGH, LINES, LOW, RELEASED, Sensors};
use xila::{
    executable::ExecutableContext,
    task::{self, TaskIdentifier},
    virtual_file_system::File,
};

testing_support::instantiate_global_allocator!();

const CONFIGURATION: &str = "/configuration.json";
/// The name of the device, with the longest length.
const NODE: &str = "garage_with_a_name_of_32_letters";

/// The address of a simulated sensor.
fn address(number: u8) -> RomCode {
    let mut address = [0x28, number, 2, 3, 4, 5, 6, 0];
    address[7] = crc8(&address[..7]);
    address
}

fn address_text(number: u8) -> String {
    address(number)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Mounts the lines `pin0` to `pin15`, the network, the bus `one_wire0` with
/// `sensors`, and the bus `one_wire1` with the sensors 8 and 9.
async fn environment<const SENSORS: usize>(
    sensors: [MockDevice; SENSORS],
) -> (&'static ExecutableContext, TaskIdentifier, &'static Board) {
    let (standard, task) = network_guest::prepare("xila-sensor-node").await;
    let context = standard.context;
    let vfs = context.virtual_file_system;
    let board: &'static Board = Box::leak(Box::default());
    for line in 0..LINES {
        let name = format!("pin{line}");
        GpioHandle::new(board, LineId::new(line))
            .mount(vfs, task, &name)
            .await
            .unwrap();
    }
    let sensors = Sensors {
        board,
        bus: MockBus::new(sensors),
        position: 0,
    };
    let others = [8, 9].map(|number| MockDevice::new(address(number), 0, false));
    OneWireHandle::new(sensors)
        .mount(vfs, task, "one_wire0")
        .await
        .unwrap();
    OneWireHandle::new(MockBus::new(others))
        .mount(vfs, task, "one_wire1")
        .await
        .unwrap();
    mount_messages(context, task).await;
    mqtt_broker::mount(context, task).await;
    (context, task, board)
}

async fn write_configuration(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    path: &str,
    port: u16,
    entries: &str,
) {
    // The longest texts, so that the memory test has all its bytes.
    let (identifier, credential) = ("i".repeat(64), "c".repeat(128));
    let configuration = format!(
        r#"{{"broker": {{"host": "127.0.0.1", "port": {port}, "client_identifier": "{identifier}",
            "user_name": "{credential}", "password": "{credential}"}},
            "name": "{NODE}", {entries}}}"#
    );
    let vfs = context.virtual_file_system;
    File::write_to_path(vfs, task, path, configuration.as_bytes())
        .await
        .unwrap();
}

/// Runs the service until `script` ends. The broker listens before the service
/// starts.
async fn run<const SENSORS: usize>(
    port: u16,
    entries: &str,
    sensors: [MockDevice; SENSORS],
    script: impl AsyncFnOnce(&'static ExecutableContext, Broker, &'static Board),
) -> String {
    let (context, task, board) = environment(sensors).await;
    write_configuration(context, task, CONFIGURATION, port, entries).await;
    let standard = standard(context, task).await;
    let broker = Broker::listen(context, port).await;
    let server = script(context, broker, board);
    network_guest::run_until(standard, &[CONFIGURATION], server).await;
    errors(context, task).await
}

/// Accepts a session with its subscription to the commands.
async fn accept(broker: &mut Broker, port: u16) {
    broker.accept_session(port).await;
    let filter = format!("xila/{NODE}/+/set");
    assert_eq!(broker.accept_subscription().await.0, filter.as_bytes());
}

/// Reads the next publication. A value has quality 1, and this confirms it. A
/// retained message has quality 0. Answers each keep-alive packet.
async fn next(broker: &mut Broker) -> (String, String, bool) {
    const QUALITY_1: u8 = PUBLISH | 2;
    loop {
        let packet = broker.packet().await;
        if packet == [0xc0, 0] {
            broker.send(&[0xd0, 0]).await;
            continue;
        }
        let is_value = packet[0] & RETAIN == 0;
        let kind = if is_value {
            QUALITY_1
        } else {
            PUBLISH | RETAIN
        };
        assert_eq!(packet[0], kind, "{packet:?}");
        let start = 2 + usize::from(packet[1] & 0x80 != 0);
        let length = usize::from(u16::from_be_bytes([packet[start], packet[start + 1]]));
        let (topic, mut payload) = packet[start + 2..].split_at(length);
        if is_value {
            broker.send(&[0x40, 2, payload[0], payload[1]]).await;
            payload = &payload[2..];
        }
        let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
        return (text(topic), text(payload), !is_value);
    }
}

async fn expect(broker: &mut Broker, name: &str, payload: &str, retain: bool) {
    let expected = (format!("xila/{NODE}/{name}"), payload.into(), retain);
    assert_eq!(next(broker).await, expected);
}

async fn command(broker: &mut Broker, flags: u8, name: &str, payload: &str) {
    let topic = format!("xila/{NODE}/{name}/set");
    broker
        .send(&publication(flags, &topic, payload.as_bytes()))
        .await;
}

async fn pause() {
    task::sleep(Duration::from_millis(10)).await;
}

/// Waits until an output has the level `state`.
async fn reach(board: &Board, line: usize, state: u8) {
    while board.state(line) != state {
        pause().await;
    }
}

/// Gives a level to an input, and waits until the service has read it.
async fn drive_and_read(board: &Board, line: usize, level: bool) {
    board.drive(line, level);
    // A read that is in progress can have the old level.
    let reads = board.reads(line) + 2;
    while board.reads(line) < reads {
        pause().await;
    }
}

/// Waits for a message of the service. It is not in the messages that [`run`]
/// returns.
async fn wait_for_message(context: &'static ExecutableContext, text: &str) {
    let task = context.task_manager.get_current_task_identifier().await;
    let start = Instant::now();
    let mut messages = String::new();
    while !messages.contains(text) {
        assert!(start.elapsed() < Duration::from_secs(15), "{messages}");
        pause().await;
        messages += &errors(context, task).await;
    }
}

#[task::test]
async fn each_entry_appears_in_home_assistant_with_its_value() {
    const PORT: u16 = 51341;
    // A contact to ground, which closes with the door. `ON` means open.
    let entries = r#""inputs": [{"name": "door", "line": "pin0", "pull": "up", "class": "door"}],
        "outputs": [{"name": "light", "line": "pin1"}],
        "temperatures": [{"name": "freezer", "period": 90}]"#;
    let sensor = MockDevice::new(address(1), -0x0121, false);
    run(PORT, entries, [sensor], async |_, mut broker, _| {
        accept(&mut broker, PORT).await;
        for (component, name, member, value) in [
            ("binary_sensor", "door", "device_class", "door"),
            ("switch", "light", "command_topic", "~/light/set"),
            ("sensor", "freezer", "unit_of_measurement", "°C"),
        ] {
            let (actual, payload, retain) = next(&mut broker).await;
            assert_eq!(
                actual,
                format!("homeassistant/{component}/xila-{NODE}/{name}/config")
            );
            assert!(retain);
            let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
            assert_eq!(payload["~"], format!("xila/{NODE}"));
            assert_eq!(payload["availability_topic"], "~/availability");
            assert_eq!(payload[member], value);
            let expiry = match member {
                "device_class" => 75.into(),
                "command_topic" => serde_json::Value::Null,
                _ => 105.into(),
            };
            assert_eq!(payload["expire_after"], expiry);
        }
        expect(&mut broker, "availability", "online", true).await;
        // The line is low: the door is closed.
        expect(&mut broker, "door", "OFF", false).await;
        expect(&mut broker, "light", "OFF", false).await;
        expect(&mut broker, "freezer", "-18.1", false).await;
    })
    .await;
}

#[task::test]
async fn an_input_changes_after_its_bounce() {
    const PORT: u16 = 51342;
    // Much longer than the pulse, also on a slow computer.
    let entries = r#""discovery": false, "inputs": [
        {"name": "door", "line": "pin0", "debounce": 1000}]"#;
    run(PORT, entries, [], async |_, mut broker, board| {
        broker.accept_session(PORT).await;
        expect(&mut broker, "availability", "online", true).await;
        expect(&mut broker, "door", "OFF", false).await;
        // A pulse that is shorter than the delay gives no message.
        drive_and_read(board, 0, true).await;
        drive_and_read(board, 0, false).await;
        let start = Instant::now();
        board.drive(0, true);
        expect(&mut broker, "door", "ON", false).await;
        // A message of the pulse would be here at once. The service can take its
        // time a moment before it reads the line.
        assert!(start.elapsed() >= Duration::from_millis(900));
        board.drive(0, false);
        expect(&mut broker, "door", "OFF", false).await;
    })
    .await;
}

/// Waits for `new` on a topic that can still give `old`.
async fn change(broker: &mut Broker, name: &str, old: &str, new: &str) {
    loop {
        let (topic, payload, _) = next(broker).await;
        assert_eq!(topic, format!("xila/{NODE}/{name}"));
        if payload == new {
            return;
        }
        assert_eq!(payload, old);
    }
}

/// A sensor fails and works again. Home Assistant shows an entity with the value
/// `None` as unknown.
async fn fail_sensor(port: u16, fault: Fault, problem: &str) {
    let entries = r#""discovery": false, "temperatures": [{"name": "freezer", "period": 1}]"#;
    let sensor = MockDevice::new(address(1), -0x0121, false);
    let messages = run(port, entries, [sensor], async |_, mut broker, board| {
        broker.accept_session(port).await;
        expect(&mut broker, "availability", "online", true).await;
        expect(&mut broker, "freezer", "-18.1", false).await;
        board.set_fault(fault);
        change(&mut broker, "freezer", "-18.1", "None").await;
        board.set_fault(Fault::None);
        change(&mut broker, "freezer", "None", "-18.1").await;
    })
    .await;
    assert_eq!(messages.matches(problem).count(), 1, "{messages}");
}

#[task::test]
async fn a_sensor_without_an_answer_has_no_old_value() {
    fail_sensor(51350, Fault::NoAnswer, "does not answer").await;
}

#[task::test]
async fn a_damaged_answer_gives_no_old_value() {
    fail_sensor(51354, Fault::Damaged, "is damaged").await;
}

#[task::test]
async fn a_sensor_without_supply_has_no_old_value() {
    fail_sensor(51355, Fault::NoSupply, "did not measure").await;
}

#[task::test]
async fn a_failed_input_has_no_old_value() {
    const PORT: u16 = 51351;
    // A push button to ground: the low level is on.
    let entries = r#""discovery": false, "inputs": [
        {"name": "button", "line": "pin0", "pull": "up", "inverted": true}]"#;
    let messages = run(PORT, entries, [], async |_, mut broker, board| {
        broker.accept_session(PORT).await;
        expect(&mut broker, "availability", "online", true).await;
        expect(&mut broker, "button", "ON", false).await;
        board.set_broken(0, true);
        expect(&mut broker, "button", "None", false).await;
        // The line changed during the failure.
        board.drive(0, true);
        board.set_broken(0, false);
        expect(&mut broker, "button", "OFF", false).await;
    })
    .await;
    assert_eq!(messages.matches("button: ").count(), 1, "{messages}");
}

#[task::test]
async fn only_a_new_and_valid_command_moves_an_output() {
    const PORT: u16 = 51343;
    let entries = r#""discovery": false, "outputs": [
        {"name": "light", "line": "pin1"},
        {"name": "relay", "line": "pin2", "inverted": true}]"#;
    let messages = run(PORT, entries, [], async |_, mut broker, board| {
        accept(&mut broker, PORT).await;
        expect(&mut broker, "availability", "online", true).await;
        expect(&mut broker, "light", "OFF", false).await;
        expect(&mut broker, "relay", "OFF", false).await;
        assert_eq!([board.state(1), board.state(2)], [LOW, HIGH]);

        command(&mut broker, 0, "relay", "ON").await;
        expect(&mut broker, "relay", "ON", false).await;
        assert_eq!([board.state(1), board.state(2)], [LOW, LOW]);

        command(&mut broker, RETAIN, "light", "ON").await;
        command(&mut broker, 0, "light", "on").await;
        command(&mut broker, 0, "door", "ON").await;
        // A command without a change gets an answer too.
        command(&mut broker, 0, "relay", "ON").await;
        expect(&mut broker, "relay", "ON", false).await;
        assert_eq!([board.state(1), board.state(2)], [LOW, LOW]);
    })
    .await;
    assert!(
        messages.contains("light: ignored a retained command"),
        "{messages}"
    );
    assert!(
        messages.contains("light: ignored a command that is not ON or OFF"),
        "{messages}"
    );
}

const SAFE_OUTPUTS: &str = r#""discovery": false, "outputs": [
    {"name": "keep", "line": "pin1"},
    {"name": "heater", "line": "pin2", "start": "on", "without_broker": "off"}]"#;

#[task::test]
async fn a_lost_broker_gives_the_safe_states_and_a_returned_one_gets_all_values() {
    const PORT: u16 = 51344;
    let messages = run(
        PORT,
        SAFE_OUTPUTS,
        [],
        async |context, mut broker, board| {
            accept(&mut broker, PORT).await;
            expect(&mut broker, "availability", "online", true).await;
            expect(&mut broker, "keep", "OFF", false).await;
            expect(&mut broker, "heater", "ON", false).await;
            command(&mut broker, 0, "keep", "ON").await;
            expect(&mut broker, "keep", "ON", false).await;
            assert_eq!([board.state(1), board.state(2)], [HIGH, HIGH]);
            broker.close().await;
            reach(board, 2, LOW).await;
            assert_eq!(board.state(1), HIGH);

            let mut broker = Broker::listen(context, PORT).await;
            accept(&mut broker, PORT).await;
            expect(&mut broker, "availability", "online", true).await;
            expect(&mut broker, "keep", "ON", false).await;
            expect(&mut broker, "heater", "OFF", false).await;
            assert_eq!([board.state(1), board.state(2)], [HIGH, LOW]);
        },
    )
    .await;
    assert!(
        messages.contains("broker 127.0.0.1: the broker closed the connection"),
        "{messages}"
    );
}

/// The connection stays open and answers TCP, but the broker does not answer the
/// keep-alive packet. A test of Core covers a lost network.
#[task::test]
async fn a_silent_broker_gives_the_safe_states() {
    const PORT: u16 = 51345;
    run(
        PORT,
        SAFE_OUTPUTS,
        [],
        async |context, mut broker, board| {
            accept(&mut broker, PORT).await;
            assert_eq!(board.state(2), HIGH);
            reach(board, 2, LOW).await;
            assert_eq!(board.state(1), LOW);
            let message = "the broker closed the connection, or the network is lost";
            wait_for_message(context, message).await;
        },
    )
    .await;
}

#[task::test]
async fn a_broker_that_refuses_the_session_gives_the_reason() {
    const PORT: u16 = 51346;
    run(
        PORT,
        SAFE_OUTPUTS,
        [],
        async |context, mut broker, board| {
            broker.accept(PORT).await;
            // Without a session, the outputs have the state of the start.
            assert_eq!([board.state(1), board.state(2)], [LOW, HIGH]);
            broker.send(&[0x20, 2, 0, 5]).await;
            wait_for_message(context, "check the user name, the password").await;
            broker.close().await;
            let mut broker = Broker::listen(context, PORT).await;
            broker.accept(PORT).await;
            assert_eq!([board.state(1), board.state(2)], [LOW, HIGH]);
        },
    )
    .await;
}

/// Runs the service with a file that it must refuse. Returns its message.
async fn refused(entries: &str) -> (String, &'static Board) {
    let (context, task, board) = environment([]).await;
    write_configuration(context, task, CONFIGURATION, 1, entries).await;
    let standard = standard(context, task).await;
    let status = network_guest::run(standard, &[CONFIGURATION], async {}).await;
    assert_ne!(status, 0);
    (errors(context, task).await, board)
}

#[task::test]
async fn a_wrong_file_ends_the_service_with_the_name_of_the_entry() {
    let (message, _) =
        refused(r#""inputs": [{"name": "door", "line": "pin0", "pul": "up"}]"#).await;
    let expected = "sensor_node: /configuration.json: inputs, input 1 (door), pul: unknown key\n";
    assert_eq!(message, expected);
}

/// The first output is valid, but it must not move for a file that is wrong.
#[task::test]
async fn a_wrong_line_moves_no_output() {
    let entries = r#""outputs": [{"name": "light", "line": "pin1", "start": "on"},
        {"name": "relay", "line": "pin16"}]"#;
    let (message, board) = refused(entries).await;
    assert_eq!(
        message,
        "sensor_node: relay, line pin16: this board has no such line\n"
    );
    assert_eq!([board.state(1), board.changes(1)], [RELEASED, 0]);
}

#[task::test]
async fn several_sensors_need_their_addresses() {
    const PORT: u16 = 51347;
    let entries = format!(
        r#""discovery": false, "temperatures": [{{"name": "unknown", "bus": "one_wire1"}},
           {{"name": "second", "address": "{}"}}, {{"name": "absent", "address": "{}"}}]"#,
        address_text(2),
        address_text(3),
    );
    let sensors = [
        MockDevice::new(address(1), 0x0191, false),
        MockDevice::new(address(2), 0x00a2, false),
    ];
    let messages = run(PORT, &entries, sensors, async |_, mut broker, _| {
        broker.accept_session(PORT).await;
        expect(&mut broker, "availability", "online", true).await;
        expect(&mut broker, "unknown", "None", false).await;
        expect(&mut broker, "second", "10.1", false).await;
        expect(&mut broker, "absent", "None", false).await;
    })
    .await;
    let list = format!(
        "unknown: the bus has several sensors, add an address: {}, {}\n",
        address_text(8),
        address_text(9)
    );
    assert!(messages.contains(&list), "{messages}");
    assert!(
        messages.contains("absent: the sensor does not answer"),
        "{messages}"
    );
}

/// The build script of the service sets the limit of the memory.
#[task::test]
async fn the_largest_configuration_fits_in_the_memory_of_the_guest() {
    const PORT: u16 = 51348;
    let label = "\\\"".repeat(64);
    let entry = |prefix: &str, number: usize, rest: &str| {
        format!(r#"{{"name": "{prefix}{number:x>31}", "label": "{label}", {rest}}}"#)
    };
    let class = format!(r#", "class": "{}""#, "c".repeat(32));
    let lines = |prefix: &str, first: usize, rest: &str| {
        let entries = (first..first + 8)
            .map(|line| entry(prefix, line, &format!(r#""line": "pin{line}"{rest}"#)));
        entries.collect::<Vec<_>>().join(",")
    };
    let sensors = (0..8).map(|number| {
        let address = address_text(number);
        entry(
            "t",
            number.into(),
            &format!(r#""period": 1, "address": "{address}""#),
        )
    });
    let entries = format!(
        r#""inputs": [{}], "outputs": [{}], "temperatures": [{}]"#,
        lines("i", 0, &class),
        lines("o", 8, ""),
        sensors.collect::<Vec<_>>().join(",")
    );
    let sensors = core::array::from_fn::<_, 8, _>(|number| {
        MockDevice::new(address(number as u8), 0x0191, false)
    });
    run(PORT, &entries, sensors, async |_, mut broker, _| {
        accept(&mut broker, PORT).await;
        for _ in 0..24 {
            assert!(next(&mut broker).await.0.starts_with("homeassistant/"));
        }
        expect(&mut broker, "availability", "online", true).await;
        for index in 0..24 {
            let payload = next(&mut broker).await.1;
            assert_eq!(payload == "25.1", index >= 16);
        }
    })
    .await;
}
