//! The configuration file of the Sensor Node.

use crate::sensor::{self, Address};
use mqtt_service::{
    configuration::{
        Broker, Error, Json, MAXIMUM_LABEL_LENGTH, MAXIMUM_NAME_LENGTH, Result, boolean, choice,
        list, members, name, optional_text, period, required, whole,
    },
    topic::is_reserved,
};
use std::{string::String, time::Duration, vec::Vec};
use wasm_response::json::Source;

/// The most inputs, the most outputs and the most temperature sensors.
pub const MAXIMUM_ENTRIES: usize = 8;
/// The longest delay against the bounce of a contact, in milliseconds.
const MAXIMUM_DEBOUNCE: u32 = 10_000;

#[derive(Debug)]
pub struct Configuration {
    pub broker: Broker,
    /// The name of the device in the topics and in Home Assistant.
    pub name: String,
    /// Describe the entries to Home Assistant.
    pub discovery: bool,
    /// The longest time between two publications of the state of a line.
    pub longest_period: Duration,
    pub inputs: Vec<Input>,
    pub outputs: Vec<Output>,
    pub temperatures: Vec<Temperature>,
}

/// The pull resistor of an input. The number is the one of `ConfigureAbi`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pull {
    None = 0,
    Up = 1,
    Down = 2,
}

/// A digital input. It is on when the line is high, or low with `is_inverted`.
#[derive(Debug)]
pub struct Input {
    pub name: String,
    pub label: String,
    pub line: String,
    pub pull: Pull,
    pub is_inverted: bool,
    pub debounce: Duration,
    /// The device class of Home Assistant. It can be empty.
    pub class: String,
}

/// A digital output, with the same meaning of `is_inverted`.
#[derive(Debug)]
pub struct Output {
    pub name: String,
    pub label: String,
    pub line: String,
    pub is_inverted: bool,
    /// The state from the start of the service to the first command.
    pub start: bool,
    /// The state after the connection to the broker is lost. `None` keeps the
    /// last one.
    pub without_broker: Option<bool>,
}

/// A DS18B20 temperature sensor.
#[derive(Debug)]
pub struct Temperature {
    pub name: String,
    pub label: String,
    pub bus: String,
    /// `None` for the only entry and the only sensor of the bus.
    pub address: Option<Address>,
    pub period: Duration,
}

/// Checks the name, and uses it for an empty label.
fn finish(found: &str, label: &mut String) -> Result<String> {
    if found.is_empty() {
        return Err(Error::new("missing").within("name"));
    }
    if is_reserved(found) {
        return Err(Error::new("the service uses this name").within("name"));
    }
    if label.is_empty() {
        label.push_str(found);
    }
    Ok(found.into())
}

impl Configuration {
    pub fn read(source: impl Source) -> Result<Self> {
        let mut json = Json::new(source);
        let (mut broker, mut found) = (None, None);
        let (mut discovery, mut longest_period) = (true, Duration::from_secs(60));
        let (mut inputs, mut outputs, mut temperatures) = (Vec::new(), Vec::new(), Vec::new());
        members(&mut json, |json, key| {
            match key {
                "broker" => broker = Some(Broker::read(json)?),
                "name" => found = Some(name(json)?),
                "discovery" => discovery = boolean(json)?,
                "longest_period" => longest_period = period(json)?,
                "inputs" => {
                    inputs = list(
                        json,
                        "input",
                        MAXIMUM_ENTRIES,
                        |input| &input.name,
                        Input::read,
                    )?;
                }
                "outputs" => {
                    outputs = list(
                        json,
                        "output",
                        MAXIMUM_ENTRIES,
                        |output| &output.name,
                        Output::read,
                    )?;
                }
                "temperatures" => {
                    temperatures = list(
                        json,
                        "sensor",
                        MAXIMUM_ENTRIES,
                        |sensor| &sensor.name,
                        Temperature::read,
                    )?;
                }
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        json.finish()?;
        let configuration = Self {
            broker: required(broker, "broker")?,
            name: required(found, "name")?,
            discovery,
            longest_period,
            inputs,
            outputs,
            temperatures,
        };
        configuration.check()?;
        Ok(configuration)
    }

    /// Finds a name or a line that two lists use.
    fn check(&self) -> Result<()> {
        let inputs = self.inputs.iter().map(|input| (&input.name, &input.line));
        let outputs = self
            .outputs
            .iter()
            .map(|output| (&output.name, &output.line));
        let lines: Vec<_> = inputs.chain(outputs).collect();
        for (index, (name, line)) in lines.iter().enumerate() {
            if lines[..index].iter().any(|(_, other)| other == line) {
                return Err(Error::new("another entry uses this line")
                    .within("line")
                    .within(name));
            }
        }
        let sensors = self.temperatures.iter().map(|sensor| &sensor.name);
        let names: Vec<_> = lines.iter().map(|(name, _)| *name).chain(sensors).collect();
        for (index, name) in names.iter().enumerate() {
            if names[..index].contains(name) {
                return Err(Error::new("another entry has this name").within(name));
            }
        }
        // Two entries for one sensor can show the value of a wrong place.
        for (index, sensor) in self.temperatures.iter().enumerate() {
            for other in &self.temperatures[..index] {
                let is_unclear = sensor.address.is_none() || other.address.is_none();
                let problem = if is_unclear && sensor.bus == other.bus {
                    "several sensors use this bus, add an address to each of them"
                } else if !is_unclear && sensor.address == other.address {
                    "another entry uses this sensor"
                } else {
                    continue;
                };
                return Err(Error::new(problem).within("address").within(&sensor.name));
            }
        }
        if names.is_empty() {
            return Err(Error::new("add inputs, outputs or temperatures"));
        }
        Ok(())
    }
}

impl Input {
    fn read<S: Source>(json: &mut Json<S>, found: &mut String) -> Result<Self> {
        let (mut label, mut line, mut pull) = (String::new(), None, Pull::None);
        let (mut is_inverted, mut debounce) = (false, 50);
        let mut class = String::new();
        members(json, |json, key| {
            match key {
                "name" => *found = name(json)?,
                "label" => label = optional_text(json, MAXIMUM_LABEL_LENGTH)?,
                "line" => line = Some(name(json)?),
                "pull" => {
                    let choices = [("none", Pull::None), ("up", Pull::Up), ("down", Pull::Down)];
                    pull = choice(json, &choices)?;
                }
                "inverted" => is_inverted = boolean(json)?,
                "debounce" => debounce = whole(json, 0, MAXIMUM_DEBOUNCE)?,
                "class" => class = name(json)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(Self {
            name: finish(found, &mut label)?,
            label,
            line: required(line, "line")?,
            pull,
            is_inverted,
            debounce: Duration::from_millis(debounce.into()),
            class,
        })
    }
}

impl Output {
    fn read<S: Source>(json: &mut Json<S>, found: &mut String) -> Result<Self> {
        let (mut label, mut line, mut is_inverted) = (String::new(), None, false);
        let (mut start, mut without_broker) = (false, None);
        members(json, |json, key| {
            match key {
                "name" => *found = name(json)?,
                "label" => label = optional_text(json, MAXIMUM_LABEL_LENGTH)?,
                "line" => line = Some(name(json)?),
                "inverted" => is_inverted = boolean(json)?,
                "start" => start = choice(json, &[("off", false), ("on", true)])?,
                "without_broker" => {
                    let choices = [("keep", None), ("off", Some(false)), ("on", Some(true))];
                    without_broker = choice(json, &choices)?;
                }
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(Self {
            name: finish(found, &mut label)?,
            label,
            line: required(line, "line")?,
            is_inverted,
            start,
            without_broker,
        })
    }
}

impl Temperature {
    fn read<S: Source>(json: &mut Json<S>, found: &mut String) -> Result<Self> {
        let (mut label, mut bus, mut address) = (String::new(), None, None);
        let mut time = Duration::from_secs(30);
        members(json, |json, key| {
            match key {
                "name" => *found = name(json)?,
                "label" => label = optional_text(json, MAXIMUM_LABEL_LENGTH)?,
                "bus" => bus = Some(name(json)?),
                "address" => {
                    let text = optional_text(json, MAXIMUM_NAME_LENGTH)?;
                    address = Some(sensor::address(&text).ok_or_else(|| {
                        Error::new("not the address of a DS18B20, 16 digits that start with 28")
                    })?);
                }
                "period" => time = period(json)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(Self {
            name: finish(found, &mut label)?,
            label,
            bus: bus.unwrap_or_else(|| "one_wire0".into()),
            address,
            period: time,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_response::json::SliceSource;

    fn read(text: &str) -> Result<Configuration> {
        Configuration::read(SliceSource::new(text.as_bytes()))
    }

    #[test]
    fn a_wrong_file_names_the_entry() {
        let start = r#"{"broker": {"host": "b"}, "name": "garage""#;
        for (rest, expected) in [
            ("", "add inputs, outputs or temperatures"),
            (
                r#", "inputs": [{"name": "door", "line": "pin4", "pull": "high"}]"#,
                "inputs, input 1 (door), pull: use one of none, up, down",
            ),
            (
                r#", "inputs": [{"name": "door", "line": "../adc"}]"#,
                "inputs, input 1 (door), line: use letters, digits and _ only",
            ),
            (
                r#", "inputs": [{"line": "pin4"}]"#,
                "inputs, input 1, name: missing",
            ),
            (
                r#", "outputs": [{"name": "light"}]"#,
                "outputs, output 1 (light), line: missing",
            ),
            (
                r#", "outputs": [{"name": "light", "line": "pin5", "start": "keep"}]"#,
                "outputs, output 1 (light), start: use one of off, on",
            ),
            (
                r#", "outputs": [{"name": "availability", "line": "pin5"}]"#,
                "outputs, output 1 (availability), name: the service uses this name",
            ),
            (
                r#", "temperatures": [{"name": "room", "address": "28"}]"#,
                "temperatures, sensor 1 (room), address: not the address of a DS18B20, \
                 16 digits that start with 28",
            ),
            (
                r#", "inputs": [{"name": "a", "line": "pin4"}],
                    "outputs": [{"name": "b", "line": "pin4"}]"#,
                "b, line: another entry uses this line",
            ),
            (
                r#", "inputs": [{"name": "a", "line": "pin4"}], "temperatures": [{"name": "a"}]"#,
                "a: another entry has this name",
            ),
            (
                r#", "temperatures": [{"name": "a"}, {"name": "b"}]"#,
                "b, address: several sensors use this bus, add an address to each of them",
            ),
            (
                r#", "temperatures": [{"name": "a", "address": "280102030405069e"}, {"name": "b"}]"#,
                "b, address: several sensors use this bus, add an address to each of them",
            ),
            (
                r#", "temperatures": [{"name": "a", "address": "280102030405069e"},
                    {"name": "b", "bus": "other", "address": "280102030405069E"}]"#,
                "b, address: another entry uses this sensor",
            ),
        ] {
            let error = read(&format!("{start}{rest}}}")).unwrap_err();
            assert_eq!(error.to_string(), expected);
        }
        let error = read(r#"{"broker": {"host": "b"}}"#).unwrap_err();
        assert_eq!(error.to_string(), "name: missing");
    }

    #[test]
    fn the_example_of_the_documentation_is_valid() {
        let (_, example) = include_str!("../README.md").split_once("```json").unwrap();
        let (example, _) = example.split_once("```").unwrap();
        let configuration = read(example).unwrap();
        assert_eq!(configuration.outputs[1].without_broker, Some(false));
        assert_eq!(configuration.temperatures[0].address, None);
    }

    #[test]
    fn an_output_is_off_at_the_start_and_keeps_its_state_without_the_broker() {
        let text = r#"{"broker": {"host": "b"}, "name": "garage", "outputs": [
            {"name": "light", "line": "pin5"},
            {"name": "heater", "line": "pin6", "start": "on", "without_broker": "off"}]}"#;
        let outputs = read(text).unwrap().outputs;
        assert_eq!((outputs[0].start, outputs[0].without_broker), (false, None));
        assert_eq!(
            (outputs[1].start, outputs[1].without_broker),
            (true, Some(false))
        );
        assert_eq!(outputs[0].label, "light");
    }
}
