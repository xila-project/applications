//! Runs a guest with the MQTT client of the guest API against a scripted
//! broker on the loopback interface.
#![cfg(all(
    feature = "engine_wasmi",
    not(feature = "memory_64"),
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]

#[path = "support/mqtt_broker.rs"]
mod mqtt_broker;
#[path = "support/network_guest.rs"]
mod network_guest;

use core::time::Duration;
use embassy_futures::select::{Either, select};
use mqtt_broker::{Broker, DISCONNECT, RETAIN, publication};
use std::sync::Mutex;
use xila::{
    executable::ExecutableContext,
    task,
    time::{Manager, MonotonicClock},
};

testing_support::instantiate_global_allocator!();

/// Runs a scenario of the guest and the broker side at the same time.
async fn run(scenario: &str, port: u16, broker: impl AsyncFnOnce(Broker)) {
    let (standard, task) = network_guest::prepare("xila-wasm-mqtt-guest").await;
    let context = standard.context;
    mqtt_broker::mount(context, task).await;
    let listener = Broker::listen(context, port).await;
    let arguments = [scenario, &port.to_string()];
    let status = network_guest::run(standard, &arguments, broker(listener)).await;
    assert_eq!(status, 0);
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

#[task::test]
async fn a_guest_waits_for_the_results_of_its_commands() {
    const PORT: u16 = 51304;
    run("results", PORT, async |mut broker| {
        broker.accept_session(PORT).await;
        assert_eq!(
            broker.confirm_publication().await,
            publication(0, "state", b"1")
        );
        let ([high, low], packet) = broker.unconfirmed_publication().await;
        assert_eq!(packet, publication(0, "state", b"2"));
        // The guest ends the session only after the result.
        let wait = task::sleep(Duration::from_millis(100));
        assert!(matches!(
            select(broker.packet(), wait).await,
            Either::Second(())
        ));
        broker.send(&[0x40, 2, high, low]).await;
        assert_eq!(broker.packet().await, DISCONNECT);
        broker.close().await;
    })
    .await;
}

#[task::test]
async fn a_guest_gets_no_result_from_a_lost_session() {
    const PORT: u16 = 51305;
    run("lost", PORT, async |mut broker| {
        broker.accept_session(PORT).await;
        broker.unconfirmed_publication().await;
        broker.close().await;
    })
    .await;
}

/// The guest runs `mqtt_service`, the common part of the services.
#[task::test]
async fn a_service_reports_a_refused_subscription_and_repeats_a_lost_value() {
    const PORT: u16 = 51306;
    let (mut standard, task) = network_guest::prepare("xila-wasm-mqtt-guest").await;
    let context = standard.context;
    mqtt_broker::mount(context, task).await;
    let mut errors = network_guest::read_errors(&mut standard).await;
    let mut broker = Broker::listen(context, PORT).await;
    let value = publication(0, "a/state", b"ON");
    let server = async {
        broker.accept_session(PORT).await;
        broker.refuse_subscription().await;
        let refusal = "the broker refused the subscription: check the rights";
        network_guest::expect_error(&mut errors, refusal).await;
        broker.close().await;

        // The broker takes the value, but fails before it confirms it.
        let mut broker = Broker::listen(context, PORT).await;
        broker.accept_session(PORT).await;
        assert_eq!(broker.accept_subscription().await, (b"a/set".to_vec(), 1));
        assert_eq!(broker.unconfirmed_publication().await.1, value);
        broker.close().await;

        let mut broker = Broker::listen(context, PORT).await;
        broker.accept_session(PORT).await;
        broker.accept_subscription().await;
        assert_eq!(broker.confirm_publication().await, value);
        broker.close().await;
    };
    network_guest::run_until(standard, &["service", &PORT.to_string()], server).await;
}

/// The clock of the system, with an offset that the test can increase.
struct TestClock {
    manager: &'static Manager<'static>,
    offset: Mutex<Duration>,
}

impl MonotonicClock for TestClock {
    fn now(&self) -> Duration {
        self.manager.monotonic_now() + *self.offset.lock().unwrap()
    }
}

/// The broker takes a value and stays connected, but does not confirm the value.
#[task::test]
async fn a_service_ends_a_session_without_a_confirmation_after_30_seconds() {
    const PORT: u16 = 51307;
    let (mut standard, task) = network_guest::prepare("xila-wasm-mqtt-guest").await;
    let old = standard.context;
    let clock: &'static TestClock = Box::leak(Box::new(TestClock {
        manager: old.time_manager,
        offset: Mutex::default(),
    }));
    let time = Box::leak(Box::new(Manager::with_clock(clock)));
    let mut context = ExecutableContext::new(
        old.task_manager,
        old.users_manager,
        old.virtual_file_system,
        time,
    );
    context.network_manager = old.network_manager;
    let context: &'static ExecutableContext = Box::leak(Box::new(context));
    standard.context = context;
    mqtt_broker::mount(context, task).await;
    let mut errors = network_guest::read_errors(&mut standard).await;
    let mut broker = Broker::listen(context, PORT).await;
    let server = async {
        broker.accept_session(PORT).await;
        broker.accept_subscription().await;
        let (_, value) = broker.unconfirmed_publication().await;
        *clock.offset.lock().unwrap() = Duration::from_secs(25);
        let wait = task::sleep(Duration::from_millis(300));
        assert!(matches!(
            select(broker.packet(), wait).await,
            Either::Second(())
        ));
        *clock.offset.lock().unwrap() = Duration::from_secs(31);
        assert_eq!(broker.packet().await, DISCONNECT);
        network_guest::expect_error(&mut errors, "timed out").await;
        broker.close().await;

        let mut broker = Broker::listen(context, PORT).await;
        broker.accept_session(PORT).await;
        broker.accept_subscription().await;
        assert_eq!(broker.confirm_publication().await, value);
        broker.close().await;
    };
    network_guest::run_until(standard, &["service", &PORT.to_string()], server).await;
}
