//! The configuration file and the sessions of a running service.

use crate::{
    broker::{Step, next_delay, reason},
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
use wasm::mqtt::{
    Client, Command, Connect, DEFAULT_PORT, DEFAULT_SECURE_PORT, Event, NO_IDENTIFIER, Quality,
};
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

/// The identifiers of the commands with a result. With the results, the client
/// finds a broker that hangs: the session ends when commands wait and no result
/// arrives for 30 seconds. The publications have the same identifier. So a wrong
/// broker that omits one confirmation, but sends the later ones, is not found.
const SUBSCRIPTION: u16 = 1;
const PUBLICATION: u16 = 2;
/// The time between two looks at the events while a result is missing.
const RESULT_INTERVAL: Duration = Duration::from_millis(50);
/// The longest wait for the last event of a session that ended.
const END_LIMIT: Duration = Duration::from_secs(1);

/// A session that the broker accepted. `on_message` gets each message as soon
/// as a call reads it.
pub struct Session<'a> {
    client: Client,
    on_message: &'a dyn Fn(&Message<'_>),
    step: Step,
}

impl<'a> Session<'a> {
    fn connect(
        broker: &Broker,
        keep_alive: u16,
        on_message: &'a dyn Fn(&Message<'_>),
    ) -> Result<Self> {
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
            keep_alive,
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
            return Err(reason(error, Step::Connect));
        }
        Ok(Self {
            client,
            on_message,
            step: Step::Serve,
        })
    }

    /// Reads the events that are ready. The keep-alive time of [`run`] limits the
    /// time between two calls.
    pub fn receive(&mut self) -> Result<()> {
        self.receive_for(Duration::ZERO)
    }

    /// Reads events until none arrives for `limit`.
    fn receive_for(&mut self, limit: Duration) -> Result<()> {
        loop {
            match self
                .client
                .wait_event_for(limit)
                .map_err(|error| error.to_string())?
            {
                None => return Ok(()),
                Some(Event::Message(message)) => (self.on_message)(&message),
                Some(Event::Disconnected { error }) => return Err(reason(error, self.step)),
                Some(Event::Completed {
                    identifier: SUBSCRIPTION,
                }) => self.step = Step::Serve,
                Some(Event::Connected { .. } | Event::Completed { .. }) => {}
            }
        }
    }

    /// Sends a command, and reads the events that would block it.
    fn send(&mut self, command: &Command<'_>) -> Result<()> {
        while let Err(error) = self.client.send(command) {
            // The last event has the reason when the session ended. It arrives
            // after the event that the device holds.
            let has_ended = error.kind() == ErrorKind::BrokenPipe;
            self.receive_for(if has_ended { END_LIMIT } else { Duration::ZERO })?;
            if error.kind() != ErrorKind::WouldBlock {
                return Err(error.to_string());
            }
        }
        Ok(())
    }

    /// Asks for the messages that `filter` selects, and waits until the broker
    /// accepts it.
    pub fn subscribe(&mut self, filter: &str) -> Result<()> {
        self.step = Step::Subscribe;
        self.send(&Command::Subscribe {
            identifier: SUBSCRIPTION,
            filter,
            maximum_quality: Quality::AtLeastOnce,
        })?;
        loop {
            self.receive()?;
            if self.step == Step::Serve {
                return Ok(());
            }
            sleep(RESULT_INTERVAL);
        }
    }

    /// Sleeps for `duration`, or for a shorter time while a result is missing.
    /// The next command waits until the service reads the result.
    pub fn sleep(&self, duration: Duration) {
        sleep(if self.client.waits_for_results() {
            duration.min(RESULT_INTERVAL)
        } else {
            duration
        });
    }

    /// Publishes a value, without a wait for its confirmation. The session ends
    /// when values wait and the broker confirms none for 30 seconds. Thus the
    /// service must publish all its last values at the start of each session.
    ///
    /// A retained message has no confirmation. A part of the transmit buffer of the
    /// device is not available for messages that wait, so a long discovery message
    /// would not fit there. The confirmation of a later value shows that the broker
    /// has it, so publish a value after the retained messages.
    pub fn publish(&mut self, topic: &str, payload: &str, retain: bool) -> Result<()> {
        let (identifier, quality) = if retain {
            (NO_IDENTIFIER, Quality::AtMostOnce)
        } else {
            (PUBLICATION, Quality::AtLeastOnce)
        };
        self.send(&Command::Publish {
            identifier,
            topic,
            payload: payload.as_bytes(),
            quality,
            retain,
        })
    }
}

/// Connects to the broker again and again. `serve` runs one session until it
/// fails, and `lost` runs after each session. One session can publish the values
/// of several devices.
///
/// `keep_alive` is in seconds. The MQTT device ends the session when the network
/// gives no answer for 1.5 times this time (xila-project/core#1463).
///
/// A short time needs a service that calls [`Session::receive`] often. The device
/// holds one event. While a second one waits, it sends nothing and reads nothing.
/// It asks the broker for an answer when it sent nothing for half of `keep_alive`,
/// or for `keep_alive` less 5 seconds if that is longer. It ends the session when
/// it does not read this answer in 5 seconds. Several events can wait, and each
/// call can free only one of them. So use 8 only if `serve` calls `receive` each
/// second. If not, use 60: then the device asks only after 55 seconds without a
/// packet to the broker.
pub fn run(
    service: &str,
    broker: &Broker,
    keep_alive: u16,
    on_message: &dyn Fn(&Message<'_>),
    mut serve: impl FnMut(&mut Session<'_>) -> Result<Infallible>,
    mut lost: impl FnMut(),
) -> ! {
    let host = &broker.host;
    let mut delay = Duration::ZERO;
    let mut last_error = String::new();
    loop {
        let mut length = Duration::ZERO;
        let error = match Session::connect(broker, keep_alive, on_message) {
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
