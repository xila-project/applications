//! The configuration file and the sessions of a running service.

use crate::{
    broker::{next_delay, reason},
    configuration::{self, Broker},
};
use std::{
    convert::Infallible,
    eprintln,
    fs::File,
    io::{self, BufReader, ErrorKind, Read},
    path::PathBuf,
    string::{String, ToString},
    thread::sleep,
    time::{Duration, Instant},
};
pub use wasm::mqtt::Message;
use wasm::mqtt::{Client, Connect, DEFAULT_PORT, DEFAULT_SECURE_PORT, Event, Quality};
use wasm_response::json::Source;

/// The bytes of the configuration file.
pub struct FileSource(io::Bytes<BufReader<File>>);

impl Source for FileSource {
    fn next_byte(&mut self) -> wasm_response::Result<Option<u8>> {
        self.0
            .next()
            .transpose()
            .map_err(|_| wasm_response::Error::Network)
    }
}

/// Reads the file that the first argument names. Without an argument, the file
/// is `configuration.json` in the configuration directory of the application.
/// After an error, writes a message and returns `None`.
pub fn load<T>(
    service: &str,
    read: impl FnOnce(FileSource) -> configuration::Result<T>,
) -> Option<T> {
    let path = std::env::args_os().nth(1).map_or_else(
        || {
            let directory = std::env::var_os("XILA_APPLICATION_CONFIGURATION");
            PathBuf::from(directory.unwrap_or_default()).join("configuration.json")
        },
        PathBuf::from,
    );
    let result = match File::open(&path) {
        Ok(file) => {
            let source = FileSource(BufReader::with_capacity(256, file).bytes());
            read(source).map_err(|error| error.to_string())
        }
        Err(error) => Err(error.to_string()),
    };
    result
        .inspect_err(|error| eprintln!("{service}: {}: {error}", path.display()))
        .ok()
}

/// The result of an operation of a session. The error is the reason that ended
/// the session, for a person.
pub type Result<T> = core::result::Result<T, String>;

/// The keep-alive time of a session, in seconds. The MQTT device ends the session
/// when the network gives no answer for 1.5 times this time, so after 12 seconds
/// (xila-project/core#1463). It finds a broker that hangs only when the service
/// publishes nothing for some seconds (xila-project/core#1465).
const KEEP_ALIVE: u16 = 8;

/// A session that the broker accepted. `on_message` gets each message as soon
/// as a call reads it.
pub struct Session<'a> {
    client: Client,
    on_message: &'a dyn Fn(&Message<'_>),
}

impl<'a> Session<'a> {
    fn connect(broker: &Broker, on_message: &'a dyn Fn(&Message<'_>)) -> Result<Self> {
        let port = if broker.secure {
            DEFAULT_SECURE_PORT
        } else {
            DEFAULT_PORT
        };
        let connect = Connect {
            port: broker.port.unwrap_or(port),
            secure: broker.secure,
            client_identifier: &broker.client_identifier,
            user_name: &broker.user_name,
            password: broker.password.as_bytes(),
            keep_alive: KEEP_ALIVE,
            ..Connect::new(&broker.host)
        };
        let mut client = match Client::connect(&connect) {
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Err("this system has no MQTT device".into());
            }
            result => result.map_err(|error| error.to_string())?,
        };
        // The MQTT device ends an attempt after 15 seconds.
        if let Event::Disconnected { error } =
            client.wait_event().map_err(|error| error.to_string())?
        {
            return Err(reason(error, false));
        }
        Ok(Self { client, on_message })
    }

    /// Reads the events that are ready. Call it at least each second.
    pub fn receive(&mut self) -> Result<()> {
        loop {
            match self
                .client
                .poll_event()
                .map_err(|error| error.to_string())?
            {
                None => return Ok(()),
                Some(Event::Message(message)) => (self.on_message)(&message),
                Some(Event::Disconnected { error }) => return Err(reason(error, true)),
                Some(Event::Connected { .. } | Event::Completed { .. }) => {}
            }
        }
    }

    /// Sends a command, and reads the events that would block it.
    fn send(&mut self, mut command: impl FnMut(&mut Client) -> io::Result<()>) -> Result<()> {
        while let Err(error) = command(&mut self.client) {
            // The last event has the reason when the session ended.
            self.receive()?;
            if error.kind() != ErrorKind::WouldBlock {
                return Err(error.to_string());
            }
        }
        Ok(())
    }

    /// Asks for the messages that `filter` selects.
    pub fn subscribe(&mut self, filter: &str) -> Result<()> {
        self.send(|client| client.subscribe(filter, Quality::AtLeastOnce))
    }

    /// Publishes without an acknowledgement, because a new session sends all
    /// the values again.
    pub fn publish(&mut self, topic: &str, payload: &str, retain: bool) -> Result<()> {
        self.send(|client| client.publish(topic, payload.as_bytes(), Quality::AtMostOnce, retain))
    }
}

/// Connects to the broker again and again. `serve` runs one session until it
/// fails, and `lost` runs after each session. One session can publish the values
/// of several devices.
pub fn run(
    service: &str,
    broker: &Broker,
    on_message: &dyn Fn(&Message<'_>),
    mut serve: impl FnMut(&mut Session<'_>) -> Result<Infallible>,
    mut lost: impl FnMut(),
) -> ! {
    let host = &broker.host;
    let mut delay = Duration::ZERO;
    let mut last_error = String::new();
    loop {
        let mut length = Duration::ZERO;
        let error = match Session::connect(broker, on_message) {
            Ok(mut session) => {
                eprintln!("{service}: broker {host}: connected");
                last_error.clear();
                let start = Instant::now();
                let Err(error) = serve(&mut session);
                length = start.elapsed();
                lost();
                error
            }
            Err(error) => error,
        };
        // A broker that stays away gives one message.
        if error != last_error {
            eprintln!("{service}: broker {host}: {error}");
            last_error = error;
        }
        delay = next_delay(delay, length);
        sleep(delay);
    }
}
