//! The guest of the test `tcp`.
//! Usage: `tcp_guest exchange|refused|ended|silent|unanswered|denied PORT`.

#[cfg(target_arch = "wasm32")]
mod guest {
    use std::{
        io::{ErrorKind, Read, Write},
        time::{Duration, Instant},
    };
    use wasm::tcp::Client;

    const LIMIT: Duration = Duration::from_secs(10);
    const SHORT_LIMIT: Duration = Duration::from_millis(100);

    fn connect(port: u16) -> Client {
        Client::connect("127.0.0.1", port, LIMIT).unwrap()
    }

    fn connection_error(host: &str, port: u16, limit: Duration) -> ErrorKind {
        let start = Instant::now();
        let error = Client::connect(host, port, limit).err().unwrap();
        // A refusal ends the wait before the limit.
        assert!(start.elapsed() < LIMIT / 2);
        error.kind()
    }

    /// Sends more bytes than the socket holds, and reads them back.
    pub fn exchange(port: u16) {
        let mut client = connect(port);
        let request: Vec<u8> = (0..5000_u16).map(|number| number as u8).collect();
        client.write_all(&request).unwrap();
        let mut answer = vec![0; request.len()];
        client.read_exact(&mut answer).unwrap();
        assert_eq!(answer, request);
    }

    pub fn refused(port: u16) {
        assert_eq!(
            connection_error("127.0.0.1", port, LIMIT),
            ErrorKind::ConnectionRefused
        );
        for (host, port, limit) in [
            ("", port, LIMIT),
            ("127.0.0.1", 0, LIMIT),
            ("127.0.0.1", port, Duration::ZERO),
            ("127.0.0.1", port, Duration::MAX),
            ("a".repeat(241).as_str(), port, LIMIT),
        ] {
            assert_eq!(connection_error(host, port, limit), ErrorKind::InvalidInput);
        }
    }

    /// Reads the last bytes of a server that closes, then of one that resets.
    pub fn ended(port: u16) {
        let mut client = connect(port);
        let mut answer = [0; 8];
        assert_eq!(
            client.read_exact(&mut answer).unwrap_err().kind(),
            ErrorKind::UnexpectedEof
        );
        assert_eq!(&answer[..4], b"last");
        assert_eq!(client.read(&mut answer).unwrap(), 0);
        drop(client);
        let mut client = connect(port + 1);
        assert_eq!(
            client.read(&mut answer).unwrap_err().kind(),
            ErrorKind::ConnectionReset
        );
    }

    /// Waits for a server that sends a part of the answer, slowly.
    pub fn silent(port: u16) {
        let mut client = connect(port);
        let start = Instant::now();
        client.set_deadline(start + SHORT_LIMIT);
        let mut answer = [0; 1000];
        assert_eq!(
            client.read_exact(&mut answer).unwrap_err().kind(),
            ErrorKind::TimedOut
        );
        assert_eq!(answer[0], b'x');
        assert!((SHORT_LIMIT..LIMIT / 2).contains(&start.elapsed()));
        // The connection stays open. A later deadline gives more time.
        client.set_deadline(Instant::now() + LIMIT);
        client.write_all(b"stop").unwrap();
    }

    /// Connects to an address that no interface has.
    pub fn unanswered(port: u16) {
        assert_eq!(
            connection_error("127.0.0.3", port, SHORT_LIMIT),
            ErrorKind::TimedOut
        );
    }

    /// Runs as a user that has no right on the device.
    pub fn denied(port: u16) {
        assert_eq!(
            connection_error("127.0.0.1", port, LIMIT),
            ErrorKind::PermissionDenied
        );
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {
    let arguments: Vec<String> = std::env::args().collect();
    let [.., scenario, port] = arguments.as_slice() else {
        panic!("usage: tcp_guest SCENARIO PORT");
    };
    let port = port.parse().unwrap();
    match scenario.as_str() {
        "exchange" => guest::exchange(port),
        "refused" => guest::refused(port),
        "ended" => guest::ended(port),
        "silent" => guest::silent(port),
        "unanswered" => guest::unanswered(port),
        "denied" => guest::denied(port),
        _ => panic!("unknown scenario"),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    println!("This program is a WebAssembly guest. Build it for wasm32-wasip1.");
}
