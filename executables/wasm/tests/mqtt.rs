//! Runs a guest with the MQTT client of the guest API against a scripted
//! broker on the loopback interface.
#![cfg(all(
    feature = "engine_wasmi",
    not(feature = "memory_64"),
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]

#[path = "support/mqtt_broker.rs"]
mod mqtt_broker;

use core::time::Duration;
use embassy_futures::{
    join::join,
    select::{Either, select},
};
use mqtt_broker::{Broker, DISCONNECT, RETAIN, publication};
use xila::{
    executable::{self, build_crate},
    task,
};

testing_support::instantiate_global_allocator!();

/// Runs a scenario of the guest and the broker side at the same time.
async fn run(scenario: &str, port: u16, broker: impl AsyncFnOnce(Broker)) {
    let standard = testing::initialize(false, true).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    mqtt_broker::mount(context, task).await;
    let module = build_crate("xila-wasm-mqtt-guest").unwrap();
    testing::load_file(context.virtual_file_system, module, "/mqtt_guest.wasm")
        .await
        .unwrap();
    wasm::WasmExecutable::new(wasm::WasmiEngine::DEFAULT)
        .mount(context, task, "/applications/executables/wasm")
        .await
        .unwrap();

    let listener = Broker::listen(context, port).await;
    let port = port.to_string();
    let arguments = [
        "--developer-mode",
        "/mqtt_guest.wasm",
        "--",
        scenario,
        &port,
    ]
    .map(String::from)
    .to_vec();
    let guest = async {
        executable::execute(
            context,
            "/applications/executables/wasm",
            arguments,
            standard,
            None,
        )
        .await
        .unwrap()
        .join()
        .await
    };
    match select(
        join(guest, broker(listener)),
        task::sleep(Duration::from_secs(20)),
    )
    .await
    {
        Either::First((status, ())) => assert_eq!(status, 0),
        Either::Second(()) => panic!("the test timed out"),
    }
}

#[task::test]
async fn a_guest_subscribes_and_publishes() {
    const PORT: u16 = 51301;
    run("exchange", PORT, async |mut broker| {
        let connect = broker.accept_session(PORT).await;
        assert!(connect.ends_with(b"\x00\x05guest"));
        assert_eq!(broker.accept_subscription().await, (b"a/#".to_vec(), 1));
        for state in [b"1", b"2", b"3"] {
            assert_eq!(broker.packet().await, publication(0, "state", state));
        }
        broker.send(&publication(RETAIN, "a/b", &[b'm'; 600])).await;
        assert_eq!(
            broker.packet().await,
            publication(RETAIN, "answer", &[b'r'; 600])
        );
        assert_eq!(broker.packet().await, DISCONNECT);
        broker.close().await;
    })
    .await;
}

/// A blocking write would wait for ever here: the session takes no command
/// while its events have no reader.
#[task::test]
async fn a_guest_with_one_task_is_not_blocked_by_unread_messages() {
    const PORT: u16 = 51302;
    run("crowded", PORT, async |mut broker| {
        broker.accept_session(PORT).await;
        broker.accept_subscription().await;
        for number in 0..8 {
            broker.send(&publication(0, "a", &[number])).await;
        }
        for number in 0..8 {
            assert_eq!(broker.packet().await, publication(0, "n", &[number]));
        }
        assert_eq!(broker.packet().await, DISCONNECT);
        broker.close().await;
    })
    .await;
}

#[task::test]
async fn a_guest_sees_the_end_of_a_refused_session() {
    const PORT: u16 = 51303;
    run("refused", PORT, async |mut broker| {
        broker.accept(PORT).await;
        // Return code 5: not authorized.
        broker.send(&[0x20, 2, 0, 5]).await;
        broker.close().await;
    })
    .await;
}
