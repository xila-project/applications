//! The service: one task that reads the devices one after the other and
//! publishes the values in one MQTT session.

use modbus_mqtt::{
    configuration::{self, Configuration},
    modbus::{self, Buffer, DEVICE_LIMIT, Error},
    register::Group,
    topic::{self, AVAILABLE, UNAVAILABLE},
};
use mqtt_service::{
    broker::next_delay,
    service::{self, Session},
    topic::{Topics, UNKNOWN},
};
use std::{
    convert::Infallible,
    io::ErrorKind,
    ops::Range,
    process::ExitCode,
    time::{Duration, Instant},
};
use wasm::tcp;

const NAME: &str = "modbus_mqtt";
/// After this time, a device ends its turn, so a slow one does not stop the
/// others.
const TURN_LIMIT: Duration = Duration::from_secs(1);
/// The longest sleep. The session needs a reader for its events.
const EVENT_INTERVAL: Duration = Duration::from_secs(1);
/// The keep-alive time of the session, in seconds. Each silent device blocks the
/// loop for [`DEVICE_LIMIT`], so a short time would end a good session.
const KEEP_ALIVE: u16 = 60;

pub fn run() -> ExitCode {
    let Some(configuration) = service::load(NAME, Configuration::read) else {
        return ExitCode::FAILURE;
    };
    let mut devices: Vec<_> = configuration
        .devices
        .iter()
        .map(|device| Device::new(&configuration, device))
        .collect();
    service::run(
        NAME,
        &configuration.broker,
        KEEP_ALIVE,
        &|_| {},
        |session| serve(&mut devices, session),
        || {},
    )
}

/// Runs one session with the broker, until it fails.
fn serve(devices: &mut [Device<'_>], session: &mut Session<'_>) -> service::Result<Infallible> {
    for device in &mut *devices {
        device.start(session)?;
    }
    loop {
        let mut next = Instant::now() + EVENT_INTERVAL;
        for device in &mut *devices {
            if device.next() <= Instant::now() {
                device.poll(session)?;
            }
            session.receive()?;
            next = next.min(device.next());
        }
        session.sleep(next.saturating_duration_since(Instant::now()));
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
    topics: Topics<'a>,
    client: Option<tcp::Client>,
    transaction: u16,
    states: Vec<State>,
    /// The last published availability of this session.
    is_available: Option<bool>,
    /// The time between a failure and the next connection.
    delay: Duration,
    /// The time of the next connection, after a failure.
    retry: Instant,
}

/// The reason that ends the poll of a device.
enum Failure {
    Session(String),
    Device(Error),
}

impl From<String> for Failure {
    fn from(error: String) -> Self {
        Self::Session(error)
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
            topics: topic::topics(configuration, device),
            client: None,
            transaction: 0,
            states: device.registers.iter().map(new_state).collect(),
            is_available: None,
            delay: Duration::ZERO,
            retry: now,
        }
    }

    /// Describes the registers in a new session, and makes each of them due.
    fn start(&mut self, session: &mut Session<'_>) -> service::Result<()> {
        if self.configuration.discovery {
            for register in &self.device.registers {
                let (topic, payload) = topic::discovery(self.configuration, self.device, register);
                session.publish(&topic, &payload, true)?;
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

    fn set_available(
        &mut self,
        session: &mut Session<'_>,
        is_available: bool,
    ) -> service::Result<()> {
        if self.is_available == Some(is_available) {
            return Ok(());
        }
        let topic = self.topics.availability();
        let payload = if is_available { AVAILABLE } else { UNAVAILABLE };
        session.publish(&topic, payload, true)?;
        self.is_available = Some(is_available);
        Ok(())
    }

    /// Reads and publishes the registers that are due.
    fn poll(&mut self, session: &mut Session<'_>) -> service::Result<()> {
        match self.read_due(session) {
            Ok(()) => self.delay = Duration::ZERO,
            Err(Failure::Session(error)) => return Err(error),
            Err(Failure::Device(error)) => {
                self.client = None;
                self.delay = next_delay(self.delay, Duration::ZERO);
                self.retry = Instant::now() + self.delay;
                if self.is_available != Some(false) {
                    eprintln!("{NAME}: {}: {error}", self.device.name);
                    self.set_available(session, false)?;
                    // Home Assistant keeps the last values, and would show
                    // them again when the device returns.
                    for register in &self.device.registers {
                        let topic = self.topics.value(&register.name);
                        session.publish(&topic, UNKNOWN, false)?;
                    }
                }
                self.forget();
            }
        }
        Ok(())
    }

    /// Reads the registers that are due, until the end of the turn. The other
    /// registers stay due, so the next turn starts with them.
    fn read_due(&mut self, session: &mut Session<'_>) -> Result<(), Failure> {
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
            self.set_available(session, true)?;
            for index in range {
                if self.states[index].next <= now {
                    let bits = match &result {
                        Ok(()) => Ok(registers[index].bits(&group, modbus::data(&group, &buffer))),
                        Err(error) => Err(error),
                    };
                    self.publish(session, index, bits)?;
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
        session: &mut Session<'_>,
        index: usize,
        bits: Result<u32, &Error>,
    ) -> service::Result<()> {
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
                    eprintln!("{NAME}: {device}/{}: {error}", register.name);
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
        let topic = self.topics.value(&register.name);
        session.publish(&topic, &text, false)?;
        state.published = Some((bits, now));
        Ok(())
    }
}
