//! Runs the service Modbus TCP to MQTT against a simulated device and a
//! scripted broker on the loopback interface.
#![cfg(all(
    feature = "engine_wasmi",
    not(feature = "memory_64"),
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]

#[allow(dead_code, reason = "the service has no subscription")]
#[path = "support/mqtt_broker.rs"]
mod mqtt_broker;
#[path = "support/network_guest.rs"]
mod network_guest;
#[path = "support/service_installation.rs"]
mod service_installation;

#[path = "modbus_mqtt/installation.rs"]
mod installation;

use embassy_futures::select::{Either, select};
use mqtt_broker::{Broker, RETAIN, loopback};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};
use xila::{
    executable::{ExecutableContext, Standard},
    network::{Port, TcpSocket, tcp_client::TcpClientDevice},
    task::{self, TaskIdentifier},
    virtual_file_system::File,
};

testing_support::instantiate_global_allocator!();

const CONFIGURATION: &str = "/configuration.json";
const AVAILABILITY: &str = "modbus/meter/availability";

/// A Modbus TCP device. It works with the bytes of the specification.
struct Meter {
    socket: TcpSocket,
    port: u16,
}

impl Meter {
    async fn listen(context: &'static ExecutableContext, port: u16) -> Self {
        let socket = loopback::listen(context, port).await;
        Self { socket, port }
    }

    async fn accept(&mut self) {
        let port = Port::from_inner(self.port);
        let accepted = self.socket.accept(Some(loopback::HOST), port);
        accepted.await.unwrap();
    }

    /// Accepts the next connection of a device that returns.
    async fn accept_again(context: &'static ExecutableContext, port: u16) -> Self {
        let mut meter = Self::listen(context, port).await;
        meter.accept().await;
        meter
    }

    /// Reads one request. Returns the function, the address and the count, or
    /// `None` after the service closed the connection.
    async fn request(&mut self) -> Option<([u8; 12], u8, usize, usize)> {
        let mut request = [0; 12];
        let mut filled = 0;
        while filled < request.len() {
            match self.socket.read(&mut request[filled..]).await {
                Ok(0) | Err(_) => return None,
                Ok(count) => filled += count,
            }
        }
        assert_eq!(request[2..7], [0, 0, 0, 6, 17]);
        // The functions above 4 write, or do something else than a read.
        assert!((1..=4).contains(&request[7]), "function {}", request[7]);
        let number = |at: usize| usize::from(u16::from_be_bytes([request[at], request[at + 1]]));
        Some((request, request[7], number(8), number(10)))
    }

    async fn send(&mut self, bytes: &[u8]) {
        assert_eq!(self.socket.write(bytes).await, Ok(bytes.len()));
    }

    /// The answer with `data`, or with an exception.
    fn answer(request: &[u8; 12], data: Result<&[u8], u8>) -> Vec<u8> {
        let mut answer = request[..4].to_vec();
        match data {
            Ok(data) => {
                let count = data.len() as u8;
                answer.extend_from_slice(&[0, count + 3, 17, request[7], count]);
                answer.extend_from_slice(data);
            }
            Err(code) => answer.extend_from_slice(&[0, 3, 17, request[7] | 0x80, code]),
        }
        answer
    }

    /// Answers the reads of holding registers from `words`, until the end of
    /// the connection. Another address gives the exception 2.
    async fn serve(&mut self, words: &[u16]) -> Vec<(usize, usize)> {
        let mut requests = Vec::new();
        while let Some((request, function, start, count)) = self.request().await {
            assert_eq!(function, 3);
            requests.push((start, count));
            let data: Option<Vec<u8>> = words
                .get(start..start + count)
                .map(|words| words.iter().flat_map(|word| word.to_be_bytes()).collect());
            let answer = Self::answer(&request, data.as_deref().ok_or(2));
            self.send(&answer).await;
        }
        requests
    }

    /// Ends the connection. No program listens on the port after it.
    async fn stop(mut self) {
        self.socket.close_forced().await;
    }
}

/// Prepares the network and its devices.
async fn environment() -> (Standard<'static>, TaskIdentifier) {
    let (standard, task) = network_guest::prepare("xila-modbus-mqtt").await;
    let context = standard.context;
    mqtt_broker::mount(context, task).await;
    TcpClientDevice::new(context.network_manager.unwrap(), context.task_manager)
        .mount(context.virtual_file_system, task)
        .await
        .unwrap();
    (standard, task)
}

/// Runs the service with `configuration` until `script` ends. The script gets
/// the broker on `port`, the device on the next port and the standard error of
/// the service.
async fn run_text(
    port: u16,
    configuration: &str,
    script: impl AsyncFnOnce(&'static ExecutableContext, Broker, Meter, File<'static>),
) {
    let (mut standard, task) = environment().await;
    let context = standard.context;
    File::write_to_path(
        context.virtual_file_system,
        task,
        CONFIGURATION,
        configuration.as_bytes(),
    )
    .await
    .unwrap();
    let errors = network_guest::read_errors(&mut standard).await;
    // The device listens before the service starts, so no connection is refused.
    let device = Meter::listen(context, port + 1).await;
    let mut broker = Broker::listen(context, port).await;
    let server = async {
        broker.accept_session(port).await;
        script(context, broker, device, errors).await;
    };
    network_guest::run_until(standard, &[CONFIGURATION], server).await;
}

/// Runs the service with one device and its `registers`.
async fn run(
    port: u16,
    options: &str,
    registers: &str,
    script: impl AsyncFnOnce(&'static ExecutableContext, Broker, Meter),
) {
    let meter = port + 1;
    let configuration = format!(
        r#"{{"broker": {{"host": "127.0.0.1", "port": {port}}}, {options}
            "devices": [{{"name": "meter", "address": "127.0.0.1", "port": {meter},
            "unit": 17, "registers": [{registers}]}}]}}"#
    );
    run_text(port, &configuration, async |context, broker, device, _| {
        script(context, broker, device).await;
    })
    .await;
}

/// Reads and confirms one publication: the topic, the payload and the retain flag.
async fn publication(broker: &mut Broker) -> (String, String, bool) {
    parse(&broker.confirm_publication().await)
}

fn parse(packet: &[u8]) -> (String, String, bool) {
    let start = 1
        + packet[1..]
            .iter()
            .position(|byte| byte & 0x80 == 0)
            .unwrap()
        + 1;
    let length = usize::from(u16::from_be_bytes([packet[start], packet[start + 1]]));
    let (topic, payload) = packet[start + 2..].split_at(length);
    let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
    (text(topic), text(payload), packet[0] & RETAIN != 0)
}

/// Reads a value, which the broker does not keep.
async fn expect_value(broker: &mut Broker, name: &str, value: &str) {
    let (topic, payload, retain) = publication(broker).await;
    assert_eq!(
        (topic, payload),
        (format!("modbus/meter/{name}"), value.into())
    );
    assert!(!retain);
}

async fn expect_availability(broker: &mut Broker, availability: &str) {
    let expected = (AVAILABILITY.into(), availability.into(), true);
    assert_eq!(publication(broker).await, expected);
}

/// Serves the device while the broker side runs.
async fn with_meter(meter: impl Future, broker: impl Future<Output = ()>) {
    if let Either::First(_) = select(meter, broker).await {
        panic!("the service closed the connection");
    }
}

#[task::test]
async fn each_type_gives_its_value_and_neighbours_share_a_request() {
    let registers = r#"
        {"name": "f_low", "kind": "holding", "address": 10, "type": "f32", "word_order": "low_first"},
        {"name": "f_high", "kind": "holding", "address": 8, "type": "f32", "label": "Voltage", "unit": "V"},
        {"name": "i32_low", "kind": "holding", "address": 6, "type": "i32", "word_order": "low_first"},
        {"name": "u32_high", "kind": "holding", "address": 4, "type": "u32"},
        {"name": "u32_low", "kind": "holding", "address": 2, "type": "u32", "word_order": "low_first"},
        {"name": "i16", "kind": "holding", "address": 1, "type": "i16", "scale": 0.1, "offset": -40},
        {"name": "u16", "kind": "holding", "address": 0, "type": "u16"},
        {"name": "input", "kind": "input", "address": 0, "type": "u16"},
        {"name": "coil", "kind": "coil", "address": 9},
        {"name": "discrete", "kind": "discrete", "address": 9}"#;
    run(51321, "", registers, async |_, mut broker, mut meter| {
        let mut identifiers = Vec::new();
        for _ in 0..10 {
            let (topic, payload, retain) = publication(&mut broker).await;
            assert!(retain && topic.starts_with("homeassistant/"), "{topic}");
            let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
            // Home Assistant replaces `~` with the value of the member `~`.
            let text = |member: &str| payload[member].as_str().unwrap();
            let availability = text("availability_topic").replacen('~', text("~"), 1);
            assert_eq!(availability, AVAILABILITY);
            identifiers.push(payload["unique_id"].as_str().unwrap().to_owned());
        }
        assert!(identifiers.contains(&"modbus-meter-f_high".into()));
        let meter = async {
            meter.accept().await;
            for (function, start, count, data) in [
                (1, 9, 1, &[1][..]),
                (2, 9, 1, &[0]),
                (4, 0, 1, &[0x12, 0x34]),
                (
                    3,
                    0,
                    12,
                    &[
                        0xff, 0xff, 0xff, 0xfe, 0, 1, 0, 2, 0, 1, 0, 2, 0xff, 0xfe, 0xff, 0xff,
                        0x43, 0x66, 0x19, 0x9a, 0x19, 0x9a, 0x43, 0x66,
                    ],
                ),
            ] {
                let (request, actual, address, length) = meter.request().await.unwrap();
                assert_eq!((actual, address, length), (function, start, count));
                meter.send(&Meter::answer(&request, Ok(data))).await;
            }
            // The next reads are 10 seconds later.
            meter.request().await
        };
        with_meter(meter, async {
            expect_availability(&mut broker, "available").await;
            for (name, value) in [
                ("coil", "ON"),
                ("discrete", "OFF"),
                ("input", "4660"),
                ("u16", "65535"),
                ("i16", "-40.2"),
                ("u32_low", "131073"),
                ("u32_high", "65538"),
                ("i32_low", "-2"),
                ("f_high", "230.1"),
                ("f_low", "230.1"),
            ] {
                expect_value(&mut broker, name, value).await;
            }
        })
        .await;
    })
    .await;
}

/// The registers `a` and `b`, which are neighbours. The service reads them each
/// second.
const NEIGHBOURS: &str = r#"
    {"name": "a", "kind": "holding", "address": 0, "type": "u16", "period": 1},
    {"name": "b", "kind": "holding", "address": 1, "type": "u16", "period": 1}"#;
const WITHOUT_DISCOVERY: &str = r#""discovery": false,"#;

#[task::test]
async fn a_refused_register_does_not_stop_its_neighbour() {
    run(
        51323,
        WITHOUT_DISCOVERY,
        NEIGHBOURS,
        async |_, mut broker, mut meter| {
            meter.accept().await;
            with_meter(meter.serve(&[7]), async {
                expect_availability(&mut broker, "available").await;
                expect_value(&mut broker, "a", "7").await;
                expect_value(&mut broker, "b", "None").await;
            })
            .await;
            // The value stays the same, so the service publishes nothing more.
            let (a, b) = ((0, 1), (1, 1));
            let requests = async {
                let mut requests = Vec::new();
                for _ in 0..4 {
                    let (request, _, start, count) = meter.request().await.unwrap();
                    requests.push((start, count));
                    let data = if start == 0 { Ok(&[0, 7][..]) } else { Err(2) };
                    meter.send(&Meter::answer(&request, data)).await;
                }
                requests
            };
            match select(requests, publication(&mut broker)).await {
                Either::First(requests) => {
                    // The first request can be the end of the first round.
                    assert!(requests.ends_with(&[a, b]) || requests.ends_with(&[b, a]));
                    assert!(requests.iter().all(|request| [a, b].contains(request)));
                }
                Either::Second(publication) => panic!("{publication:?}"),
            }
        },
    )
    .await;
}

#[task::test]
async fn a_device_that_returns_is_available_again() {
    run(
        51325,
        WITHOUT_DISCOVERY,
        NEIGHBOURS,
        async |context, mut broker, mut meter| {
            let port = 51326;
            meter.accept().await;
            with_meter(meter.serve(&[1, 2]), async {
                expect_availability(&mut broker, "available").await;
                expect_value(&mut broker, "a", "1").await;
                expect_value(&mut broker, "b", "2").await;
            })
            .await;
            assert_eq!(meter.port, port);
            meter.stop().await;
            expect_availability(&mut broker, "unavailable").await;
            expect_value(&mut broker, "a", "None").await;
            expect_value(&mut broker, "b", "None").await;

            // The values did not change, but the service publishes them again.
            let mut meter = Meter::accept_again(context, port).await;
            with_meter(meter.serve(&[1, 2]), async {
                expect_availability(&mut broker, "available").await;
                expect_value(&mut broker, "a", "1").await;
                expect_value(&mut broker, "b", "2").await;
            })
            .await;
        },
    )
    .await;
}

/// The device stays available, but it refuses the registers for one read.
#[task::test]
async fn a_failed_register_does_not_keep_its_old_value() {
    run(
        51335,
        WITHOUT_DISCOVERY,
        NEIGHBOURS,
        async |_, mut broker, mut meter| {
            meter.accept().await;
            let device = async {
                for data in [Ok(&[0, 1, 0, 2][..]), Err(4), Ok(&[0, 1, 0, 2])] {
                    let (request, ..) = meter.request().await.unwrap();
                    meter.send(&Meter::answer(&request, data)).await;
                }
                meter.request().await
            };
            with_meter(device, async {
                expect_availability(&mut broker, "available").await;
                for (a, b) in [("1", "2"), ("None", "None"), ("1", "2")] {
                    expect_value(&mut broker, "a", a).await;
                    expect_value(&mut broker, "b", b).await;
                }
            })
            .await;
        },
    )
    .await;
}

#[task::test]
async fn a_truncated_answer_gives_no_value() {
    run(
        51327,
        WITHOUT_DISCOVERY,
        NEIGHBOURS,
        async |context, mut broker, mut meter| {
            meter.accept().await;
            let (request, ..) = meter.request().await.unwrap();
            let answer = Meter::answer(&request, Ok(&[0, 1, 0, 2]));
            meter.send(&answer[..answer.len() - 1]).await;
            meter.socket.close().await;
            expect_availability(&mut broker, "unavailable").await;
            expect_value(&mut broker, "a", "None").await;
            expect_value(&mut broker, "b", "None").await;

            // A complete frame with one register, where the service asked for two.
            let mut meter = Meter::accept_again(context, 51328).await;
            let (request, ..) = meter.request().await.unwrap();
            meter.send(&Meter::answer(&request, Ok(&[0, 1]))).await;
            assert!(meter.request().await.is_none());

            let mut meter = Meter::accept_again(context, 51328).await;
            with_meter(meter.serve(&[3, 4]), async {
                expect_availability(&mut broker, "available").await;
                expect_value(&mut broker, "a", "3").await;
                expect_value(&mut broker, "b", "4").await;
            })
            .await;
        },
    )
    .await;
}

/// The longest file that the check accepts: 8 devices, 32 registers and texts
/// of the largest length. The build script of the service sets the limit of the
/// memory.
#[task::test]
async fn the_largest_configuration_fits_in_the_memory_of_the_guest() {
    let port = 51329;
    let mut number = 0;
    let devices: Vec<_> = (0..8)
        .map(|index| {
            let registers: Vec<_> = (0..if index == 0 { 25 } else { 1 })
                .map(|_| {
                    number += 1;
                    format!(
                        r#"{{"name": "{:n>30}{number:02}", "label": "{}", "unit": "{}",
                            "kind": "holding", "address": {number}, "type": "u16"}}"#,
                        "",
                        "\\\"".repeat(64),
                        "\\\"".repeat(16),
                    )
                })
                .collect();
            let address = match index {
                0 => "127.0.0.1".into(),
                _ => format!("{index}{:a>63}", ""),
            };
            format!(
                r#"{{"name": "{:d>31}{index}", "address": "{address}", "port": {}, "unit": 17,
                    "registers": [{}]}}"#,
                "",
                port + 1,
                registers.join(",")
            )
        })
        .collect();
    let configuration = format!(
        r#"{{"broker": {{"host": "127.0.0.1", "port": {port},
                "client_identifier": "{:c>64}", "user_name": "{:u>128}", "password": "{:p>128}"}},
            "topic_prefix": "{:t>32}", "longest_period": 86400, "devices": [{}]}}"#,
        "",
        "",
        "",
        "",
        devices.join(",")
    );
    run_text(port, &configuration, async |_, mut broker, mut meter, _| {
        for _ in 0..32 {
            let topic = publication(&mut broker).await.0;
            assert!(topic.starts_with("homeassistant/"), "{topic}");
        }
        meter.accept().await;
        with_meter(meter.serve(&[5; 33]), async {
            let mut values = BTreeMap::new();
            while values.len() < 25 {
                let (topic, payload, retain) = publication(&mut broker).await;
                // The other devices publish no value.
                if !retain && payload != "None" {
                    values.insert(topic, payload);
                }
            }
            assert!(values.values().all(|value| value == "5"));
        })
        .await;
    })
    .await;
}

#[task::test]
async fn a_broker_that_returns_gets_all_again() {
    let port = 51331;
    let configuration = format!(
        r#"{{"broker": {{"host": "127.0.0.1", "port": {port}}}, "devices": [{{"name": "meter",
            "address": "127.0.0.1", "port": {}, "unit": 17, "registers": [
            {{"name": "a", "kind": "holding", "address": 0, "type": "u16", "period": 1}}]}}]}}"#,
        port + 1
    );
    run_text(
        port,
        &configuration,
        async |context, mut broker, mut meter, mut errors| {
            let discovery = publication(&mut broker).await;
            meter.accept().await;
            with_meter(meter.serve(&[7]), async {
                expect_availability(&mut broker, "available").await;
                expect_value(&mut broker, "a", "7").await;
                broker.end().await;

                // The broker refuses the credentials.
                broker = Broker::listen(context, port).await;
                broker.accept(port).await;
                broker.send(&[0x20, 2, 0, 5]).await;
                let refusal = "check the user name, the password and the client identifier";
                network_guest::expect_error(&mut errors, refusal).await;
                broker.end().await;

                broker = Broker::listen(context, port).await;
                broker.accept_session(port).await;
                assert_eq!(publication(&mut broker).await, discovery);
                expect_availability(&mut broker, "available").await;
                // The broker loses the value before it confirms it.
                let (_, packet) = broker.unconfirmed_publication().await;
                assert_eq!(parse(&packet).1, "7");
            })
            .await;

            // The value changes, and the next session gets only the last one.
            with_meter(meter.serve(&[8]), async {
                // This session was short, so the delay still grows: 4 seconds.
                broker.close().await;
                let mut broker = Broker::listen(context, port).await;
                let start = Instant::now();
                broker.accept_session(port).await;
                assert!(start.elapsed() >= Duration::from_secs(3));
                assert_eq!(publication(&mut broker).await, discovery);
                expect_availability(&mut broker, "available").await;
                expect_value(&mut broker, "a", "8").await;
            })
            .await;
        },
    )
    .await;
}

/// The session ends while the service waits for the device and the MQTT device
/// holds a result that the service did not read.
#[task::test]
async fn a_lost_session_with_an_unread_result_has_its_reason() {
    let port = 51337;
    let configuration = format!(
        r#"{{"broker": {{"host": "127.0.0.1", "port": {port}}}, "discovery": false,
            "devices": [{{"name": "meter", "address": "127.0.0.1", "port": {}, "unit": 17,
            "registers": [{{"name": "a", "kind": "holding", "address": 0, "type": "u16",
            "period": 1}}]}}]}}"#,
        port + 1
    );
    run_text(
        port,
        &configuration,
        async |_, mut broker, mut meter, mut errors| {
            meter.accept().await;
            let (request, ..) = meter.request().await.unwrap();
            meter.send(&Meter::answer(&request, Ok(&[0, 7]))).await;
            expect_availability(&mut broker, "available").await;
            let ([high, low], _) = broker.unconfirmed_publication().await;

            let (request, ..) = meter.request().await.unwrap();
            broker.send(&[0x40, 2, high, low]).await;
            task::sleep(Duration::from_millis(200)).await;
            broker.close().await;
            task::sleep(Duration::from_millis(200)).await;
            meter.send(&Meter::answer(&request, Ok(&[0, 8]))).await;
            network_guest::expect_error(&mut errors, "the broker closed the connection").await;
        },
    )
    .await;
}

#[task::test]
async fn a_slow_device_does_not_stop_the_others() {
    let port = 51333;
    let slow_port = port + 2;
    // Four registers that are not neighbours, so each has its own request.
    let registers: Vec<_> = (0..4)
        .map(|number| {
            format!(
                r#"{{"name": "r{number}", "kind": "holding", "address": {}, "type": "u16"}}"#,
                2 * number
            )
        })
        .collect();
    let configuration = format!(
        r#"{{"broker": {{"host": "127.0.0.1", "port": {port}}}, "discovery": false, "devices": [
            {{"name": "meter", "address": "127.0.0.1", "port": {}, "unit": 17, "registers": [
                {{"name": "a", "kind": "holding", "address": 0, "type": "u16", "period": 1}}]}},
            {{"name": "slow", "address": "127.0.0.1", "port": {slow_port}, "unit": 17,
                "registers": [{}]}}]}}"#,
        port + 1,
        registers.join(",")
    );
    run_text(
        port,
        &configuration,
        async |context, mut broker, mut fast, _| {
            let mut slow = Meter::listen(context, slow_port).await;
            let addresses = RefCell::new(BTreeSet::new());
            let slow = async {
                slow.accept().await;
                while let Some((request, _, start, _)) = slow.request().await {
                    addresses.borrow_mut().insert(start);
                    task::sleep(core::time::Duration::from_secs(2)).await;
                    slow.send(&Meter::answer(&request, Ok(&[0, 1]))).await;
                }
            };
            let fast = async {
                fast.accept().await;
                let mut last = Instant::now();
                let mut longest = Duration::ZERO;
                while addresses.borrow().len() < 4 {
                    let (request, ..) = fast.request().await.unwrap();
                    longest = longest.max(last.elapsed());
                    last = Instant::now();
                    fast.send(&Meter::answer(&request, Ok(&[0, 1]))).await;
                }
                // Without a turn limit, the four requests take 8 seconds.
                assert!(longest < Duration::from_secs(4), "{longest:?}");
            };
            let publications = async {
                loop {
                    publication(&mut broker).await;
                }
            };
            if let Either::First(_) = select(select(slow, publications), fast).await {
                panic!("the service closed the slow connection");
            }
        },
    )
    .await;
}

/// Silent devices block the service for 12 seconds in a row, while results of
/// the broker wait. A session with a short keep-alive time ends then.
#[task::test]
async fn silent_devices_do_not_end_the_session() {
    let port = 51361;
    let silent_ports = port + 2..port + 6;
    let registers: Vec<_> = (0..6)
        .map(|number| {
            format!(
                r#"{{"name": "r{number}", "kind": "holding", "address": {number}, "type": "u16",
                    "period": 1}}"#
            )
        })
        .collect();
    let silent: Vec<_> = silent_ports
        .clone()
        .map(|port| {
            format!(
                r#"{{"name": "s{port}", "address": "127.0.0.1", "port": {port}, "unit": 17,
                    "registers": [{{"name": "a", "kind": "coil", "address": 0}}]}}"#
            )
        })
        .collect();
    let configuration = format!(
        r#"{{"broker": {{"host": "127.0.0.1", "port": {port}}}, "discovery": false, "devices": [
            {{"name": "meter", "address": "127.0.0.1", "port": {}, "unit": 17,
                "registers": [{}]}}, {}]}}"#,
        port + 1,
        registers.join(","),
        silent.join(",")
    );
    run_text(
        port,
        &configuration,
        async |context, mut broker, mut meter, _| {
            let turn = Cell::new(0);
            // Each value changes in each turn, so each one has a result.
            let meter = async {
                meter.accept().await;
                while let Some((request, ..)) = meter.request().await {
                    turn.set(turn.get() + 1);
                    let data = [0, turn.get()].repeat(6);
                    meter.send(&Meter::answer(&request, Ok(&data))).await;
                }
            };
            with_meter(meter, async {
                // The ports refuse the first connection, so the service publishes
                // nothing about these devices later.
                for _ in silent_ports.clone() {
                    while publication(&mut broker).await.1 != "unavailable" {}
                }
                let mut sockets = Vec::new();
                for port in silent_ports {
                    // The network accepts the connection, and no program answers.
                    sockets.push(loopback::listen(context, port).await);
                }
                let start = Instant::now();
                let mut results = Vec::new();
                while turn.get() < 3 {
                    let packet = broker.packet().await;
                    if packet[0] == 0xc0 {
                        broker.send(&[0xd0, 0]).await;
                        continue;
                    }
                    assert_eq!(packet[..3], [0x32, packet[1] & 0x7f, 0], "{packet:?}");
                    let identifier = 4 + usize::from(packet[3]);
                    let [high, low] = [packet[identifier], packet[identifier + 1]];
                    results.extend_from_slice(&[0x40, 2, high, low]);
                    // The results of one turn arrive together, as from a distant broker.
                    if packet[..identifier].ends_with(b"/r5") {
                        broker.send(&core::mem::take(&mut results)).await;
                    }
                }
                assert!(start.elapsed() >= Duration::from_secs(12));
            })
            .await;
        },
    )
    .await;
}

#[task::test]
async fn a_wrong_configuration_ends_the_service_before_it_connects() {
    let (standard, task) = network_guest::prepare("xila-modbus-mqtt").await;
    let context = standard.context;
    // No network device is there, so a connection would give another status.
    let text = br#"{"broker": {"host": "b"}, "devices": []}"#;
    File::write_to_path(context.virtual_file_system, task, CONFIGURATION, text)
        .await
        .unwrap();
    let status = network_guest::run(standard, &[CONFIGURATION], async {}).await;
    assert_eq!(status, -1);
}
