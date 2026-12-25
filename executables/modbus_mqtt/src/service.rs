//! The service: one task that reads the devices one after the other and
//! publishes the values in one MQTT session.

use modbus_mqtt::{
    configuration::{self, Configuration},
    modbus::{self, Buffer, DEVICE_LIMIT, Error},
    register::Group,
    topic::{self, AVAILABLE, UNAVAILABLE, UNKNOWN},
};
use std::{
    fs::File,
    io::{self, BufReader, ErrorKind, Read},
    num::NonZeroU16,
    ops::Range,
    path::{Path, PathBuf},
    process::ExitCode,
    thread::sleep,
    time::{Duration, Instant},
};
use wasm::{
    mqtt::{Command, Connect, DEFAULT_PORT, DEFAULT_SECURE_PORT, Event, NO_IDENTIFIER, Quality},
    tcp,
};
use wasm_response::json::Source;

const FIRST_DELAY: Duration = Duration::from_secs(1);
/// The longest time between two attempts to connect. A session with the broker
/// that lasts this long is stable.
const LONGEST_DELAY: Duration = Duration::from_secs(60);
/// After this time, a device ends its turn, so a slow one does not stop the
/// others.
const TURN_LIMIT: Duration = Duration::from_secs(1);
/// The identifier of the publication of a value. All the values have the same one. So a wrong
/// broker that omits one confirmation, but sends the later ones, is not found.
const PUBLICATION: u16 = 1;
const BROKER_LIMIT: Duration = Duration::from_secs(30);
/// The number of the error `ProtocolError` of Core. A broker that refuses a
/// session gives it.
const PROTOCOL_ERROR: u16 = 0x0414;
/// The longest sleep. The session needs a reader for its events.
const EVENT_INTERVAL: Duration = Duration::from_secs(1);
/// The longest sleep while a result is missing. The next publication waits until the service
/// reads the result.
const RESULT_INTERVAL: Duration = Duration::from_millis(50);
/// The longest wait for the last event of a session that ended.
const END_LIMIT: Duration = Duration::from_secs(1);

struct FileSource(io::Bytes<BufReader<File>>);

impl Source for FileSource {
    fn next_byte(&mut self) -> wasm_response::Result<Option<u8>> {
        self.0
            .next()
            .transpose()
            .map_err(|_| wasm_response::Error::Network)
    }
}

fn read_configuration(path: &Path) -> Result<Configuration, String> {
    let file = File::open(path).map_err(|error| error.to_string())?;
    let source = FileSource(BufReader::with_capacity(256, file).bytes());
    Configuration::read(source).map_err(|error| error.to_string())
}

pub fn run() -> ExitCode {
    let path = std::env::args_os().nth(1).map_or_else(
        || {
            let directory = std::env::var_os("XILA_APPLICATION_CONFIGURATION");
            PathBuf::from(directory.unwrap_or_default()).join("configuration.json")
        },
        PathBuf::from,
    );
    let configuration = match read_configuration(&path) {
        Ok(configuration) => configuration,
        Err(error) => {
            eprintln!("modbus_mqtt: {}: {error}", path.display());
            return ExitCode::FAILURE;
        }
    };
    let mut devices: Vec<_> = configuration
        .devices
        .iter()
        .map(|device| Device::new(&configuration, device))
        .collect();
    let mut delay = Delay::default();
    loop {
        let start = Instant::now();
        let Err(error) = serve(&configuration, &mut devices);
        let host = &configuration.broker.host;
        eprintln!("modbus_mqtt: broker {host}: {error}");
        // A broker can accept a session and close it at once. Do not connect
        // to it each second.
        if start.elapsed() >= LONGEST_DELAY {
            delay = Delay::default();
        }
        sleep(delay.next());
    }
}

/// A delay that doubles after each failure, to a limit.
#[derive(Default)]
struct Delay(Duration);

impl Delay {
    fn next(&mut self) -> Duration {
        self.0 = (2 * self.0).clamp(FIRST_DELAY, LONGEST_DELAY);
        self.0
    }
}

/// The reason that a new session did not start.
fn refusal(error: Option<NonZeroU16>) -> io::Error {
    let number = error.map_or(0, NonZeroU16::get);
    io::Error::other(if number == PROTOCOL_ERROR {
        "the broker refused the session: check the user name, the password and \
         the client identifier"
            .into()
    } else {
        format!("the connection failed (error 0x{number:04x})")
    })
}

struct Broker(wasm::mqtt::Client);

impl Broker {
    fn connect(broker: &configuration::Broker) -> io::Result<Self> {
        let port = if broker.secure {
            DEFAULT_SECURE_PORT
        } else {
            DEFAULT_PORT
        };
        let mut client = wasm::mqtt::Client::connect(&Connect {
            port: broker.port.unwrap_or(port),
            secure: broker.secure,
            client_identifier: &broker.client_identifier,
            user_name: &broker.user_name,
            password: broker.password.as_bytes(),
            ..Connect::new(&broker.host)
        })?;
        match client.wait_event_for(BROKER_LIMIT)? {
            Some(Event::Connected { .. }) => Ok(Self(client)),
            Some(Event::Disconnected { error }) => Err(refusal(error)),
            Some(_) => Err(ErrorKind::InvalidData.into()),
            None => Err(ErrorKind::TimedOut.into()),
        }
    }

    /// Reads the events that are ready. The session gives no message, because
    /// this service has no subscription. It fails when publications wait and the
    /// broker confirms none for 30 seconds.
    fn receive(&mut self) -> io::Result<()> {
        self.receive_for(Duration::ZERO)
    }

    /// Reads events until none arrives for `limit`.
    fn receive_for(&mut self, limit: Duration) -> io::Result<()> {
        while let Some(event) = self.0.wait_event_for(limit)? {
            if let Event::Disconnected { error } = event {
                let number = error.map_or(0, NonZeroU16::get);
                let problem = format!("the session ended (error 0x{number:04x})");
                return Err(io::Error::other(problem));
            }
        }
        Ok(())
    }

    /// Publishes a value with a confirmation, or a retained message without one.
    /// A part of the transmit buffer of the device is not available for messages
    /// that wait, so a long discovery message would not fit there. The
    /// confirmation of a later value shows that the broker has it.
    fn publish(&mut self, topic: &str, payload: &str, retain: bool) -> io::Result<()> {
        let (identifier, quality) = if retain {
            (NO_IDENTIFIER, Quality::AtMostOnce)
        } else {
            (PUBLICATION, Quality::AtLeastOnce)
        };
        let command = Command::Publish {
            identifier,
            topic,
            payload: payload.as_bytes(),
            quality,
            retain,
        };
        while let Err(error) = self.0.send(&command) {
            // The last event has the reason when the session ended. It arrives after the event
            // that the device holds.
            let has_ended = error.kind() == ErrorKind::BrokenPipe;
            self.receive_for(if has_ended { END_LIMIT } else { Duration::ZERO })?;
            if error.kind() != ErrorKind::WouldBlock {
                return Err(error);
            }
        }
        Ok(())
    }
}

/// Runs one session with the broker, until it fails.
fn serve(
    configuration: &Configuration,
    devices: &mut [Device<'_>],
) -> io::Result<std::convert::Infallible> {
    let mut broker = Broker::connect(&configuration.broker)?;
    for device in &mut *devices {
        device.start(&mut broker)?;
    }
    loop {
        let mut next = Instant::now() + EVENT_INTERVAL;
        for device in &mut *devices {
            if device.next() <= Instant::now() {
                device.poll(&mut broker)?;
            }
            broker.receive()?;
            next = next.min(device.next());
        }
        if broker.0.waits_for_results() {
            next = next.min(Instant::now() + RESULT_INTERVAL);
        }
        sleep(next.saturating_duration_since(Instant::now()));
    }
}

/// The state of a register, in the order of the configuration.
struct State {
    /// The time of the next read.
    next: Instant,
    /// The last publication in this session: the bits of the value, or `None`
    /// after a failed read, and the time. It counts only while the session
    /// lasts: the next session publishes the value again.
    published: Option<(Option<u32>, Instant)>,
    /// The device refused a group with this register, so read it alone.
    is_alone: bool,
    /// The program wrote a message about this register.
    has_failed: bool,
}

struct Device<'a> {
    configuration: &'a Configuration,
    device: &'a configuration::Device,
    client: Option<tcp::Client>,
    transaction: u16,
    states: Vec<State>,
    /// The last published availability of this session.
    is_available: Option<bool>,
    delay: Delay,
    /// The time of the next connection, after a failure.
    retry: Instant,
}

/// The reason that ends the poll of a device.
enum Failure {
    Broker(io::Error),
    Device(Error),
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::Broker(error)
    }
}

impl<'a> Device<'a> {
    fn new(configuration: &'a Configuration, device: &'a configuration::Device) -> Self {
        let now = Instant::now();
        let new_state = |_: &_| State {
            next: now,
            published: None,
            is_alone: false,
            has_failed: false,
        };
        Self {
            configuration,
            device,
            client: None,
            transaction: 0,
            states: device.registers.iter().map(new_state).collect(),
            is_available: None,
            delay: Delay::default(),
            retry: now,
        }
    }

    /// Describes the registers in a new session, and makes each of them due.
    fn start(&mut self, broker: &mut Broker) -> io::Result<()> {
        if self.configuration.discovery {
            for register in &self.device.registers {
                let (topic, payload) = topic::discovery(self.configuration, self.device, register);
                broker.publish(&topic, &payload, true)?;
            }
        }
        self.is_available = None;
        self.retry = Instant::now();
        // A refusal can be temporary, so try the groups again.
        for state in &mut self.states {
            state.is_alone = false;
        }
        self.forget();
        Ok(())
    }

    /// Publishes each value again after the next read.
    fn forget(&mut self) {
        let now = Instant::now();
        for state in &mut self.states {
            (state.next, state.published) = (now, None);
        }
    }

    fn next(&self) -> Instant {
        let next = self.states.iter().map(|state| state.next).min();
        next.map_or(self.retry, |next| next.max(self.retry))
    }

    fn set_available(&mut self, broker: &mut Broker, is_available: bool) -> io::Result<()> {
        if self.is_available == Some(is_available) {
            return Ok(());
        }
        let topic = topic::availability(self.configuration, self.device);
        let payload = if is_available { AVAILABLE } else { UNAVAILABLE };
        broker.publish(&topic, payload, true)?;
        self.is_available = Some(is_available);
        Ok(())
    }

    /// Reads and publishes the registers that are due.
    fn poll(&mut self, broker: &mut Broker) -> io::Result<()> {
        match self.read_due(broker) {
            Ok(()) => self.delay = Delay::default(),
            Err(Failure::Broker(error)) => return Err(error),
            Err(Failure::Device(error)) => {
                self.client = None;
                self.retry = Instant::now() + self.delay.next();
                if self.is_available != Some(false) {
                    eprintln!("modbus_mqtt: {}: {error}", self.device.name);
                }
                if self.is_available != Some(false) {
                    self.set_available(broker, false)?;
                    // Home Assistant keeps the last values, and would show
                    // them again when the device returns.
                    for register in &self.device.registers {
                        let topic = topic::value(self.configuration, self.device, register);
                        broker.publish(&topic, UNKNOWN, false)?;
                    }
                }
                self.forget();
            }
        }
        Ok(())
    }

    /// Reads the registers that are due, until the end of the turn. The other
    /// registers stay due, so the next turn starts with them.
    fn read_due(&mut self, broker: &mut Broker) -> Result<(), Failure> {
        let registers = &self.device.registers;
        let now = Instant::now();
        let mut buffer: Buffer = [0; _];
        while let Some((range, group)) = self.longest_waiting(now) {
            let has_neighbours = group != Group::new(&registers[range.start]);
            let result = self.exchange(&group, &mut buffer);
            match result {
                Ok(()) => {}
                // A gateway answers for a device that does not.
                Err(error @ (Error::Connect(_) | Error::Connection(_) | Error::InvalidAnswer))
                | Err(error @ Error::Exception(10 | 11)) => return Err(Failure::Device(error)),
                // One address can be wrong. Find it, and read the others.
                Err(Error::Exception(2 | 3)) if has_neighbours => {
                    for state in &mut self.states[range] {
                        state.is_alone |= state.next <= now;
                    }
                    continue;
                }
                Err(Error::Exception(_)) => {}
            }
            self.set_available(broker, true)?;
            for index in range {
                if self.states[index].next <= now {
                    let bits = match &result {
                        Ok(()) => Ok(registers[index].bits(&group, modbus::data(&group, &buffer))),
                        Err(error) => Err(error),
                    };
                    self.publish(broker, index, bits)?;
                }
            }
            if now.elapsed() >= TURN_LIMIT {
                break;
            }
        }
        Ok(())
    }

    /// The group of due registers with the register that waits longest.
    fn longest_waiting(&self, now: Instant) -> Option<(Range<usize>, Group)> {
        let registers = &self.device.registers;
        let mut found: Option<(Instant, Range<usize>, Group)> = None;
        let mut first = 0;
        while first < registers.len() {
            if self.states[first].next > now {
                first += 1;
                continue;
            }
            let mut group = Group::new(&registers[first]);
            let mut end = first + 1;
            while let Some(state) = self.states.get(end)
                && !self.states[first].is_alone
                && (state.next > now || !state.is_alone && group.add(&registers[end]))
            {
                end += 1;
            }
            let since = self.states[first..end]
                .iter()
                .map(|state| state.next)
                .min()?;
            if found.as_ref().is_none_or(|(oldest, ..)| since < *oldest) {
                found = Some((since, first..end, group));
            }
            first = end;
        }
        found.map(|(_, range, group)| (range, group))
    }

    /// Reads one group. A device can close a connection that it did not use
    /// for some time, so this connects one more time.
    fn exchange(&mut self, group: &Group, buffer: &mut Buffer) -> Result<(), Error> {
        let has_connection = self.client.is_some();
        match self.try_exchange(group, buffer) {
            Err(Error::Connection(error))
                if has_connection && error.kind() != ErrorKind::TimedOut =>
            {
                self.client = None;
                self.try_exchange(group, buffer)
            }
            result => result,
        }
    }

    fn try_exchange(&mut self, group: &Group, buffer: &mut Buffer) -> Result<(), Error> {
        let client = match &mut self.client {
            Some(client) => client,
            client => {
                let (address, port) = (&self.device.address, self.device.port);
                let connection = tcp::Client::connect(address, port, DEVICE_LIMIT);
                client.insert(connection.map_err(Error::Connect)?)
            }
        };
        client.set_deadline(Instant::now() + DEVICE_LIMIT);
        self.transaction = self.transaction.wrapping_add(1);
        modbus::read(client, self.device.unit, self.transaction, group, buffer)
    }

    /// Publishes a value that changed, or that is older than the longest
    /// period at the next read. An error gives no value.
    fn publish(
        &mut self,
        broker: &mut Broker,
        index: usize,
        bits: Result<u32, &Error>,
    ) -> io::Result<()> {
        let register = &self.device.registers[index];
        let state = &mut self.states[index];
        let now = Instant::now();
        // The period starts at the planned time, so it does not grow with the
        // time of the reads. After a long wait, no reads are made up for.
        state.next = (state.next + register.period).max(now);
        let result = match bits {
            Ok(bits) => register
                .text(bits)
                .map(|text| (bits, text))
                .ok_or_else(|| "the value is not a finite number".into()),
            Err(error) => Err(error.to_string()),
        };
        let (bits, text) = match result {
            Ok((bits, text)) => {
                state.has_failed = false;
                (Some(bits), text)
            }
            Err(error) => {
                if !state.has_failed {
                    let device = &self.device.name;
                    eprintln!("modbus_mqtt: {device}/{}: {error}", register.name);
                    state.has_failed = true;
                }
                // Never an old value as a present one.
                (None, UNKNOWN.into())
            }
        };
        let limit = self.configuration.longest_period;
        if let Some((old_bits, time)) = state.published
            && old_bits == bits
            && state.next.saturating_duration_since(time) <= limit
        {
            return Ok(());
        }
        let topic = topic::value(self.configuration, self.device, register);
        broker.publish(&topic, &text, false)?;
        state.published = Some((bits, now));
        Ok(())
    }
}
