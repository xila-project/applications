//! The service: one task that samples the inputs, sets the outputs and
//! publishes the states in one MQTT session.

use crate::{bus, line};
use mqtt_service::{
    service::{self, Message, Session},
    topic::{OFF, ON, ONLINE, Topics, UNKNOWN, state},
};
use sensor_node::{
    configuration::{self, Configuration},
    contact::Contact,
    sensor::{self, Address, CONVERSION_TIME},
};
use std::{
    cell::Cell,
    convert::Infallible,
    fmt::Write,
    fs::File,
    process::ExitCode,
    time::{Duration, Instant},
};

const NAME: &str = "sensor_node";
const PREFIX: &str = "xila";
/// The time between two samples of the lines. A command waits for as long.
const LINE_INTERVAL: Duration = Duration::from_millis(50);
/// The time between two turns without a line. The session needs a reader.
const SENSOR_INTERVAL: Duration = Duration::from_secs(1);
/// The keep-alive time of the session, in seconds. The outputs change to their
/// state without a broker 12 seconds after the network is lost.
const KEEP_ALIVE: u16 = 8;

/// Home Assistant shows a value as unavailable this time after the next one was
/// expected. It is the second protection against an old value, for a service
/// that stopped or lost its network.
const EXPIRY_MARGIN: Duration = Duration::from_secs(15);

/// The longest time to the next measurement after a failure, so that one damaged
/// answer does not hide a value for a long period.
const RETRY_INTERVAL: Duration = Duration::from_secs(10);

/// The last level of the topic of a command.
const COMMAND: &str = "/set";

pub fn run() -> ExitCode {
    let Some(configuration) = service::load(NAME, Configuration::read) else {
        return ExitCode::FAILURE;
    };
    let (mut inputs, outputs) = match open_lines(&configuration) {
        Ok(lines) => lines,
        Err(error) => {
            eprintln!("{NAME}: {error}");
            return ExitCode::FAILURE;
        }
    };
    let mut sensors: Vec<_> = configuration.temperatures.iter().map(Sensor::new).collect();
    let topics = Topics {
        prefix: PREFIX,
        device: &configuration.name,
        version: env!("CARGO_PKG_VERSION"),
    };
    let base = topics.value("");
    let on_message = |message: &Message<'_>| {
        let name = message
            .topic
            .strip_prefix(&*base)
            .and_then(|topic| topic.strip_suffix(COMMAND));
        if let Some(output) = outputs
            .iter()
            .find(|output| name == Some(&output.entry.name))
        {
            output.command(message);
        }
    };
    service::run(
        NAME,
        &configuration.broker,
        KEEP_ALIVE,
        &on_message,
        |session| {
            serve(
                &configuration,
                topics,
                session,
                &mut inputs,
                &outputs,
                &mut sensors,
            )
        },
        || outputs.iter().for_each(Output::lose_broker),
    )
}

/// Opens and checks all the lines before it changes one, so that a wrong line
/// moves no output.
fn open_lines(configuration: &Configuration) -> Result<(Vec<Input<'_>>, Vec<Output<'_>>), String> {
    let mut inputs = Vec::new();
    for entry in &configuration.inputs {
        let file = line::open_input(&entry.line, entry.pull)
            .map_err(|error| describe(&entry.name, &entry.line, &error))?;
        inputs.push(Input {
            entry,
            file,
            contact: Contact::default(),
            published: Published::default(),
            has_failed: false,
        });
    }
    let mut outputs = Vec::new();
    for entry in &configuration.outputs {
        let file = line::open_output(&entry.line)
            .map_err(|error| describe(&entry.name, &entry.line, &error))?;
        outputs.push(Output {
            entry,
            file,
            is_on: Cell::new(entry.start),
            published: Cell::default(),
        });
    }
    for Input { entry, file, .. } in &inputs {
        line::configure_input(file, entry.pull)
            .map_err(|error| describe(&entry.name, &entry.line, &error.to_string()))?;
    }
    for Output { entry, file, .. } in &outputs {
        line::configure_output(file, entry.start != entry.is_inverted)
            .map_err(|error| describe(&entry.name, &entry.line, &error.to_string()))?;
    }
    Ok((inputs, outputs))
}

fn describe(name: &str, line: &str, error: &str) -> String {
    format!("{name}, line {line}: {error}")
}

/// Runs one session with the broker, until it fails.
fn serve(
    configuration: &Configuration,
    topics: Topics<'_>,
    session: &mut Session<'_>,
    inputs: &mut [Input<'_>],
    outputs: &[Output<'_>],
    sensors: &mut [Sensor<'_>],
) -> service::Result<Infallible> {
    if !outputs.is_empty() {
        session.subscribe(&topics.value("+/set"))?;
    }
    if configuration.discovery {
        discover(configuration, topics, session)?;
    }
    session.publish(&topics.availability(), ONLINE, true)?;
    // The broker does not keep the values, so each session sends all of them.
    inputs
        .iter_mut()
        .for_each(|input| input.published = Published::default());
    for output in outputs {
        output.published.take();
    }
    for sensor in &mut *sensors {
        sensor.next = Instant::now();
        sensor.is_measuring = false;
    }

    let longest = configuration.longest_period;
    let has_lines = !inputs.is_empty() || !outputs.is_empty();
    let interval = if has_lines {
        LINE_INTERVAL
    } else {
        SENSOR_INTERVAL
    };
    loop {
        session.receive()?;
        let now = Instant::now();
        for input in &mut *inputs {
            let is_on = input.sample(now);
            if input.published.is_due(is_on, now, longest) {
                let payload = is_on.map_or(UNKNOWN, state);
                session.publish(&topics.value(&input.entry.name), payload, false)?;
            }
        }
        for output in outputs {
            let is_on = output.is_on.get();
            let mut published = output.published.get();
            if published.is_due(Some(is_on), now, longest) {
                output.published.set(published);
                session.publish(&topics.value(&output.entry.name), state(is_on), false)?;
            }
        }
        for sensor in &mut *sensors {
            if let Some(tenths) = sensor.measure(now) {
                let payload = tenths.map_or_else(|| UNKNOWN.into(), sensor::text);
                session.publish(&topics.value(&sensor.entry.name), &payload, false)?;
            }
        }
        session.sleep(interval);
    }
}

/// Describes each entry to Home Assistant. The values of an input and of a
/// sensor expire there when the service stops, because the MQTT device has no
/// last will (xila-project/core#1435). Home Assistant has no such expiry for a
/// switch.
fn discover(
    configuration: &Configuration,
    topics: Topics<'_>,
    session: &mut Session<'_>,
) -> service::Result<()> {
    let expiry = |period: Duration| {
        let seconds = (period + EXPIRY_MARGIN).as_secs();
        format!(",\"expire_after\":{seconds}")
    };
    for entry in &configuration.inputs {
        let mut members = expiry(configuration.longest_period);
        if !entry.class.is_empty() {
            let _ = write!(members, ",\"device_class\":\"{}\"", entry.class);
        }
        let (topic, payload) =
            topics.discovery("binary_sensor", &entry.name, &entry.label, &members);
        session.publish(&topic, &payload, true)?;
    }
    for entry in &configuration.outputs {
        let members = format!(",\"command_topic\":\"~/{}{COMMAND}\"", entry.name);
        let (topic, payload) = topics.discovery("switch", &entry.name, &entry.label, &members);
        session.publish(&topic, &payload, true)?;
    }
    for entry in &configuration.temperatures {
        let mut members = expiry(entry.period);
        members.push_str(
            ",\"unit_of_measurement\":\"°C\",\"device_class\":\"temperature\",\
             \"state_class\":\"measurement\"",
        );
        let (topic, payload) = topics.discovery("sensor", &entry.name, &entry.label, &members);
        session.publish(&topic, &payload, true)?;
    }
    Ok(())
}

/// The state and the time of the last publication in this session. The state is
/// `None` when the service could not read it.
#[derive(Clone, Copy, Default)]
struct Published(Option<(Option<bool>, Instant)>);

impl Published {
    /// Returns whether `state` changed, or is as old as the longest period.
    /// Then the caller publishes it.
    fn is_due(&mut self, state: Option<bool>, now: Instant, longest: Duration) -> bool {
        let is_due = self
            .0
            .is_none_or(|(old, time)| old != state || now.duration_since(time) >= longest);
        if is_due {
            self.0 = Some((state, now));
        }
        is_due
    }
}

struct Input<'a> {
    entry: &'a configuration::Input,
    file: File,
    contact: Contact,
    published: Published,
    has_failed: bool,
}

impl Input<'_> {
    fn sample(&mut self, now: Instant) -> Option<bool> {
        let result = line::level(&self.file).map_err(|error| error.to_string());
        let Some(level) = report(&self.entry.name, &mut self.has_failed, result) else {
            // The samples before the failure say nothing about the next one.
            self.contact = Contact::default();
            return None;
        };
        let is_on = level != self.entry.is_inverted;
        Some(self.contact.sample(is_on, now, self.entry.debounce))
    }
}

/// Writes the first error of a series of errors.
fn report<T>(name: &str, has_failed: &mut bool, result: Result<T, String>) -> Option<T> {
    if let Err(error) = &result
        && !*has_failed
    {
        eprintln!("{NAME}: {name}: {error}");
    }
    *has_failed = result.is_err();
    result.ok()
}

struct Output<'a> {
    entry: &'a configuration::Output,
    file: File,
    is_on: Cell<bool>,
    published: Cell<Published>,
}

impl Output<'_> {
    fn set(&self, is_on: bool) {
        match line::set_level(&self.file, is_on != self.entry.is_inverted) {
            Ok(()) => self.is_on.set(is_on),
            Err(error) => eprintln!("{NAME}: {}: {error}", self.entry.name),
        }
        // Each command gets the state as its answer, also without a change.
        self.published.take();
    }

    fn command(&self, message: &Message<'_>) {
        let name = &self.entry.name;
        // The broker sends a retained command at each connection. It can be
        // old, so it must not move the output.
        if message.retained {
            eprintln!("{NAME}: {name}: ignored a retained command");
            return;
        }
        match message.payload {
            payload if payload == ON.as_bytes() => self.set(true),
            payload if payload == OFF.as_bytes() => self.set(false),
            _ => eprintln!("{NAME}: {name}: ignored a command that is not {ON} or {OFF}"),
        }
    }

    fn lose_broker(&self) {
        if let Some(is_on) = self.entry.without_broker {
            self.set(is_on);
        }
    }
}

struct Sensor<'a> {
    entry: &'a configuration::Temperature,
    /// The address that the configuration or a search gave.
    address: Option<Address>,
    /// The time of the next step.
    next: Instant,
    is_measuring: bool,
    has_failed: bool,
}

impl<'a> Sensor<'a> {
    fn new(entry: &'a configuration::Temperature) -> Self {
        Self {
            entry,
            address: entry.address,
            next: Instant::now(),
            is_measuring: false,
            has_failed: false,
        }
    }

    /// Starts a measurement or reads its result, without a wait. Returns
    /// something at the end of a measurement: the temperature, or `None` after a
    /// failure.
    fn measure(&mut self, now: Instant) -> Option<Option<i16>> {
        if now < self.next {
            return None;
        }
        let result = self.step();
        let period = self.entry.period;
        self.next = now
            + match result {
                Ok(None) => CONVERSION_TIME,
                Ok(Some(_)) => period,
                Err(_) => period.min(RETRY_INTERVAL),
            };
        if result.is_err() {
            // Another sensor can replace one that the service found.
            self.address = self.entry.address;
        }
        let result = result.transpose()?;
        Some(report(&self.entry.name, &mut self.has_failed, result))
    }

    fn step(&mut self) -> Result<Option<i16>, String> {
        let bus = &self.entry.bus;
        let is_measuring = core::mem::take(&mut self.is_measuring);
        let address = match self.address {
            Some(address) => address,
            None => *self.address.insert(bus::find(bus)?),
        };
        if is_measuring {
            return bus::read(bus, &address).map(Some);
        }
        bus::start(bus, &address)?;
        self.is_measuring = true;
        Ok(None)
    }
}
