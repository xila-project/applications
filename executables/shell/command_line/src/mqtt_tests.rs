//! Tests of the `mqtt` command against a scripted broker.
use super::*;
use crate::execution::write_all;
use alloc::format;
use core::time::Duration;
use embassy_futures::{
    join::join,
    select::{Either, select},
};
use xila::{
    file_system::{CreateFlags, Flags},
    task,
};

#[path = "../../../wasm/tests/support/mqtt_broker.rs"]
mod mqtt_broker;
use mqtt_broker::{Broker, DISCONNECT, RETAIN, publication};

/// Opens a file for one standard stream of the shell.
async fn stream(standard: &Standard<'static>, path: &str, contents: &[u8]) -> File<'static> {
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    let create = Some(CreateFlags::CREATE_TRUNCATE);
    let flags = Flags::new(AccessFlags::READ_WRITE, create, None);
    let mut file = File::open(context.virtual_file_system, task, path, flags)
        .await
        .unwrap();
    write_all(&mut file, contents).await.unwrap();
    file.close(context.virtual_file_system).await.unwrap();
    let flags = AccessFlags::READ_WRITE.into();
    File::open(context.virtual_file_system, task, path, flags)
        .await
        .unwrap()
}

/// A shell with a loopback interface, and the MQTT device if `mounted`.
async fn shell(input: &[u8], mounted: bool) -> Shell {
    let mut standard = testing::initialize(false, true).await;
    let task = standard
        .context
        .task_manager
        .get_current_task_identifier()
        .await;
    if mounted {
        mqtt_broker::mount(standard.context, task).await;
    }
    standard.standard_in = stream(&standard, "/input", input).await;
    standard.standard_out = stream(&standard, "/output", b"").await;
    standard.standard_error = stream(&standard, "/errors", b"").await;
    Shell::new(standard).await
}

async fn contents(shell: &Shell, path: &str) -> String {
    let mut output = Vec::new();
    File::read_from_path(
        shell.context.virtual_file_system,
        shell.task,
        path,
        &mut output,
    )
    .await
    .unwrap();
    String::from_utf8(output).unwrap()
}

/// Runs `line` and the broker side at the same time. Returns the exit status.
async fn run(
    shell: &mut Shell,
    port: u16,
    line: &str,
    broker: impl AsyncFnOnce(&mut Broker),
) -> usize {
    let mut listener = Broker::listen(shell.context, port).await;
    let both = join(shell.execute_line(line), broker(&mut listener));
    let status = match select(both, task::sleep(Duration::from_secs(20))).await {
        Either::First((status, ())) => status.unwrap(),
        Either::Second(()) => panic!("the test timed out"),
    };
    listener.close().await;
    status
}

#[task::test]
async fn publish_sends_the_message_with_the_credentials_of_the_file() {
    const PORT: u16 = 51311;
    let mut shell = shell(b"", true).await;
    let line = "echo secret > /password";
    assert_eq!(shell.execute_line(line).await.unwrap(), 0);
    let line = "mqtt publish -p 51311 -r -i lamp -u me --password-file /password 127.0.0.1 a/b 'hello world'";
    let status = run(&mut shell, PORT, line, async |broker| {
        let connect = broker.accept_session(PORT).await;
        assert!(connect.ends_with(b"\x00\x04lamp\x00\x02me\x00\x06secret"));
        assert_eq!(
            broker.packet().await,
            publication(RETAIN, "a/b", b"hello world")
        );
        assert_eq!(broker.packet().await, DISCONNECT);
    })
    .await;
    assert_eq!(status, 0, "{}", contents(&shell, "/errors").await);
    assert_eq!(contents(&shell, "/output").await, "");
}

#[task::test]
async fn publish_waits_until_the_broker_has_the_message() {
    const PORT: u16 = 51316;
    let mut shell = shell(b"", true).await;
    // The packet types of the answers, and the packet between two of them.
    for (quality, answers) in [(1, &[0x40][..]), (2, &[0x50, 0x70])] {
        let line = format!("mqtt publish -p 51316 -q {quality} 127.0.0.1 a/b on");
        let status = run(&mut shell, PORT, &line, async |broker| {
            broker.accept_session(PORT).await;
            let ([high, low], message) = broker.unconfirmed_publication().await;
            assert_eq!(message, publication(0, "a/b", b"on"));
            for (index, answer) in answers.iter().enumerate() {
                if index != 0 {
                    assert_eq!(broker.packet().await, [0x62, 2, high, low]);
                }
                let wait = task::sleep(Duration::from_millis(100));
                assert!(matches!(
                    select(broker.packet(), wait).await,
                    Either::Second(())
                ));
                broker.send(&[*answer, 2, high, low]).await;
            }
            assert_eq!(broker.packet().await, DISCONNECT);
        })
        .await;
        assert_eq!(status, 0, "{}", contents(&shell, "/errors").await);
    }
}

#[task::test]
async fn publish_fails_when_the_session_is_lost_before_the_acknowledgement() {
    const PORT: u16 = 51317;
    let mut shell = shell(b"", true).await;
    let line = "mqtt publish -p 51317 -q 1 127.0.0.1 a/b on";
    let status = run(&mut shell, PORT, line, async |broker| {
        broker.accept_session(PORT).await;
        broker.unconfirmed_publication().await;
        broker.end().await;
    })
    .await;
    assert_ne!(status, 0);
    let errors = contents(&shell, "/errors").await;
    assert!(errors.contains("The MQTT session failed"), "{errors}");
}

#[task::test]
async fn a_refused_subscription_has_its_own_error() {
    const PORT: u16 = 51318;
    let mut shell = shell(b"", true).await;
    let line = "mqtt subscribe -p 51318 127.0.0.1 secret";
    let status = run(&mut shell, PORT, line, async |broker| {
        broker.accept_session(PORT).await;
        broker.refuse_subscription().await;
    })
    .await;
    assert_ne!(status, 0);
    let errors = contents(&shell, "/errors").await;
    assert!(
        errors.contains("The broker refused the subscription"),
        "{errors}"
    );
}

#[task::test]
async fn subscribe_prints_messages_until_the_count() {
    const PORT: u16 = 51312;
    let mut shell = shell(b"", true).await;
    let line = "mqtt subscribe -p 51312 -q 1 -c 2 127.0.0.1 'a/#'";
    let status = run(&mut shell, PORT, line, async |broker| {
        broker.accept_session(PORT).await;
        assert_eq!(broker.accept_subscription().await, (b"a/#".to_vec(), 1));
        // Three messages in one segment: the command prints two.
        let messages = [("a/b", "21.5"), ("a/c", ""), ("a/d", "late")];
        let bytes = messages
            .map(|(topic, payload)| publication(0, topic, payload.as_bytes()))
            .concat();
        broker.send(&bytes).await;
        assert_eq!(broker.packet().await, DISCONNECT);
    })
    .await;
    assert_eq!(status, 0, "{}", contents(&shell, "/errors").await);
    assert_eq!(contents(&shell, "/output").await, "a/b 21.5\na/c \n");
}

#[task::test]
async fn subscribe_stops_when_a_line_arrives() {
    const PORT: u16 = 51313;
    let mut shell = shell(b"\necho next\n", true).await;
    let line = "mqtt subscribe -p 51313 127.0.0.1 a";
    let status = run(&mut shell, PORT, line, async |_| {}).await;
    assert_eq!(status, 0, "{}", contents(&shell, "/errors").await);
    // The command leaves the next line to the shell.
    let mut rest = [0; 16];
    let count = shell.standard.input().read(&mut rest).await.unwrap();
    assert_eq!(&rest[..count], b"echo next\n");
}

/// The broker accepts neither session, so both commands wait.
#[task::test]
async fn a_stop_signal_ends_a_command_that_waits() {
    const PORT: u16 = 51315;
    let mut shell = shell(b"", true).await;
    let (manager, task) = (shell.context.task_manager, shell.task);
    for (line, succeeds) in [
        // The broker did not get the message.
        ("mqtt publish -p 51315 127.0.0.1 a b", false),
        ("mqtt subscribe -p 51315 127.0.0.1 a", true),
    ] {
        let status = run(&mut shell, PORT, line, async |broker| {
            broker.accept(PORT).await;
            manager
                .send_signal(task, task::signal::Signal::Termination)
                .unwrap();
        })
        .await;
        assert_eq!(status == 0, succeeds, "{line}");
        while manager.pop_signal(task).unwrap().is_some() {}
    }
}

#[task::test]
async fn a_failed_session_gives_an_error() {
    const PORT: u16 = 51314;
    let mut shell = shell(b"", true).await;
    for line in [
        "mqtt publish -p 51314 127.0.0.1 a b",
        "mqtt subscribe -p 51314 127.0.0.1 a",
    ] {
        let status = run(&mut shell, PORT, line, async |broker| {
            broker.accept(PORT).await;
            // Return code 5: not authorized.
            broker.send(&[0x20, 2, 0, 5]).await;
        })
        .await;
        assert_ne!(status, 0);
    }
    let errors = contents(&shell, "/errors").await;
    assert_eq!(errors.matches("The MQTT session failed").count(), 2);
}

#[task::test]
async fn invalid_arguments_and_a_missing_device_give_an_error() {
    let mut shell = shell(b"", false).await;
    for (line, expected) in [
        ("mqtt listen host a", "Usage: mqtt publish"),
        ("mqtt publish -q 3 host a", "Usage: mqtt publish"),
        ("mqtt publish -c 3 host a", "Usage: mqtt publish"),
        ("mqtt subscribe host a b", "Usage: mqtt publish"),
        ("mqtt subscribe -r host a", "Usage: mqtt publish"),
        (
            "mqtt publish --password-file /missing host a",
            "Cannot read the password file",
        ),
        ("mqtt publish host a", "The MQTT device does not open"),
    ] {
        assert_ne!(shell.execute_line(line).await.unwrap(), 0, "{line}");
        let errors = contents(&shell, "/errors").await;
        let last = errors.trim_end().lines().last().unwrap();
        assert!(last.contains(expected), "{line}: {errors}");
    }
}
