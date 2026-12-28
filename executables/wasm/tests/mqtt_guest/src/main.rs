//! The guest of the test `mqtt`: one task that subscribes and publishes.
//! Usage: `mqtt_guest exchange|crowded|refused|results|lost|service PORT`.

#[cfg(target_arch = "wasm32")]
mod guest {
    use mqtt_service::{configuration::Broker, service};
    use std::{io::ErrorKind, time::Duration};
    use wasm::mqtt::{Client, Command, Connect, Event, Quality};

    fn connect(port: u16) -> Client {
        let mut client = Client::connect(&Connect {
            port,
            client_identifier: "guest",
            ..Connect::new("127.0.0.1")
        })
        .unwrap();
        assert_eq!(
            client.wait_event().unwrap(),
            Event::Connected {
                session_resumed: false
            }
        );
        client
    }

    /// Answers one message, then ends the session.
    pub fn exchange(port: u16) {
        let mut client = connect(port);
        assert!(client.poll_event().unwrap().is_none());
        let limit = Duration::from_millis(60);
        assert!(client.wait_event_for(limit).unwrap().is_none());
        // The device holds one command, so these wait for each other.
        client.subscribe("a/#", Quality::AtLeastOnce).unwrap();
        for state in [b"1", b"2", b"3"] {
            client
                .publish("state", state, Quality::AtMostOnce, false)
                .unwrap();
        }
        let Event::Message(message) = client.wait_event().unwrap() else {
            panic!("not a message");
        };
        assert_eq!((message.topic, message.retained), ("a/b", true));
        // Longer than the 256 bytes that one waiting host call moves.
        assert_eq!(message.payload, [b'm'; 600]);
        let answer = [b'r'; 600];
        client
            .publish("answer", &answer, Quality::AtMostOnce, true)
            .unwrap();
        // The device accepts no frame of this length.
        let error = client
            .publish("answer", &[0; 2000], Quality::AtMostOnce, false)
            .unwrap_err();
        assert_ne!(error.kind(), ErrorKind::WouldBlock);
        client.finish().unwrap();
    }

    /// Publishes while the guest leaves the messages of the broker unread.
    pub fn crowded(port: u16) {
        const COUNT: u8 = 8;
        let mut client = connect(port);
        client.subscribe("a", Quality::AtMostOnce).unwrap();
        // The messages fill the event queue of the device.
        std::thread::sleep(Duration::from_millis(300));
        let (mut refusals, mut messages) = (0, 0);
        for number in 0..COUNT {
            while let Err(error) = client.publish("n", &[number], Quality::AtMostOnce, false) {
                assert_eq!(error.kind(), ErrorKind::WouldBlock);
                refusals += 1;
                // The event that refused the command is ready.
                let event = client.poll_event().unwrap().unwrap();
                messages += u8::from(matches!(event, Event::Message(_)));
            }
        }
        assert_ne!(refusals, 0);
        while messages < COUNT {
            messages += u8::from(matches!(client.wait_event().unwrap(), Event::Message(_)));
        }
        client.finish().unwrap();
    }

    fn publish(client: &mut Client, identifier: u16, payload: &[u8]) {
        let command = Command::Publish {
            identifier,
            topic: "state",
            payload,
            quality: Quality::AtLeastOnce,
            retain: false,
        };
        client.send(&command).unwrap();
    }

    /// Waits for the result of a message, then ends the session after another.
    pub fn results(port: u16) {
        let mut client = connect(port);
        publish(&mut client, 7, b"1");
        let expected = Event::Completed { identifier: 7 };
        assert_eq!(client.wait_event().unwrap(), expected);
        publish(&mut client, 8, b"2");
        client.finish().unwrap();
    }

    /// Loses the session before the result.
    pub fn lost(port: u16) {
        let mut client = connect(port);
        publish(&mut client, 7, b"1");
        let error = client.finish().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::ConnectionAborted);
    }

    /// Publishes one value in each session, as a service does.
    pub fn service(port: u16) {
        let broker = Broker {
            host: "127.0.0.1".into(),
            port: Some(port),
            ..Broker::default()
        };
        let serve = |session: &mut service::Session<'_>| {
            session.subscribe("a/set")?;
            session.publish("a/state", "ON", false)?;
            loop {
                session.receive()?;
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        service::run("guest", &broker, 8, &|_| {}, serve, || {})
    }

    /// Reports the end of a session that no broker accepts.
    pub fn refused(port: u16) {
        let mut client = Client::connect(&Connect {
            port,
            ..Connect::new("127.0.0.1")
        })
        .unwrap();
        assert!(matches!(
            client.wait_event().unwrap(),
            Event::Disconnected { error: Some(_) }
        ));
        assert_eq!(
            client.wait_event().unwrap_err().kind(),
            ErrorKind::UnexpectedEof
        );
        let error = client.subscribe("a", Quality::AtMostOnce).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::BrokenPipe);
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {
    let arguments: Vec<String> = std::env::args().collect();
    let [.., scenario, port] = arguments.as_slice() else {
        panic!("usage: mqtt_guest SCENARIO PORT");
    };
    let port = port.parse().unwrap();
    match scenario.as_str() {
        "exchange" => guest::exchange(port),
        "crowded" => guest::crowded(port),
        "refused" => guest::refused(port),
        "results" => guest::results(port),
        "lost" => guest::lost(port),
        "service" => guest::service(port),
        _ => panic!("unknown scenario"),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    println!("This program is a WebAssembly guest. Build it for wasm32-wasip1.");
}
