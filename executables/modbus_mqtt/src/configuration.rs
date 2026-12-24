//! The configuration file. Each error names the entry that is wrong.

use crate::{
    register::{Kind, Register, Type},
    topic::AVAILABILITY,
};
use std::{fmt, format, string::String, time::Duration, vec::Vec};
use wasm_response::json::{Reader, Source};

/// The most devices in one file.
pub const MAXIMUM_DEVICES: usize = 8;
/// The most registers in one file, for all devices together.
pub const MAXIMUM_REGISTERS: usize = 32;
/// The longest name of a device, a register or a topic prefix.
pub const MAXIMUM_NAME_LENGTH: usize = 32;
pub const MAXIMUM_LABEL_LENGTH: usize = 64;
pub const MAXIMUM_UNIT_LENGTH: usize = 16;
/// The longest host of the broker and address of a device.
const MAXIMUM_ADDRESS_LENGTH: usize = 64;
/// The longest user name and password.
const MAXIMUM_CREDENTIAL_LENGTH: usize = 128;
/// The MQTT device refuses a longer client identifier.
const MAXIMUM_CLIENT_IDENTIFIER_LENGTH: usize = 64;
/// The longest value of an entry with a fixed list of values.
const MAXIMUM_CHOICE_LENGTH: usize = 16;
/// One day.
const MAXIMUM_PERIOD: u32 = 86_400;

#[derive(Debug)]
pub struct Configuration {
    pub broker: Broker,
    /// The first level of the topics.
    pub topic_prefix: String,
    /// Describe the registers to Home Assistant.
    pub discovery: bool,
    /// The longest time between two publications of a value.
    pub longest_period: Duration,
    pub devices: Vec<Device>,
}

#[derive(Debug, Default)]
pub struct Broker {
    pub host: String,
    pub port: Option<u16>,
    pub secure: bool,
    pub client_identifier: String,
    pub user_name: String,
    pub password: String,
}

#[derive(Debug)]
pub struct Device {
    pub name: String,
    pub address: String,
    pub port: u16,
    pub unit: u8,
    /// In the order of the tables and the addresses.
    pub registers: Vec<Register>,
}

/// A wrong entry and the reason.
#[derive(Debug, PartialEq, Eq)]
pub struct Error {
    entry: String,
    problem: String,
}

type Result<T> = core::result::Result<T, Error>;

impl Error {
    fn new(problem: impl Into<String>) -> Self {
        let entry = String::new();
        let problem = problem.into();
        Self { entry, problem }
    }

    /// Adds the entry that contains the wrong one.
    fn within(mut self, entry: &str) -> Self {
        if !self.entry.is_empty() {
            self.entry.insert_str(0, ", ");
        }
        self.entry.insert_str(0, entry);
        self
    }
}

const TOO_LONG: &str = "the text is too long";

impl From<wasm_response::Error> for Error {
    fn from(error: wasm_response::Error) -> Self {
        Self::new(match error {
            wasm_response::Error::TooLarge => TOO_LONG,
            wasm_response::Error::InvalidResponse => "not valid JSON, or a value of another type",
            _ => "cannot read the file",
        })
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.entry.is_empty() {
            return formatter.write_str(&self.problem);
        }
        write!(formatter, "{}: {}", self.entry, self.problem)
    }
}

type Json<S> = Reader<S, Error>;

/// Reads the members of an object. `member` returns `false` for a key that it
/// does not know. An unknown key is an error, because it can be a wrong
/// spelling of an optional one.
fn members<S: Source>(
    json: &mut Json<S>,
    mut member: impl FnMut(&mut Json<S>, &str) -> Result<bool>,
) -> Result<()> {
    json.object(|json, key| match member(json, key) {
        Ok(true) => Ok(()),
        Ok(false) => Err(Error::new("unknown key").within(key)),
        Err(error) => Err(error.within(key)),
    })
}

fn required<T>(value: Option<T>, key: &str) -> Result<T> {
    value.ok_or_else(|| Error::new("missing").within(key))
}

/// Text of at most `limit` bytes.
fn string<S: Source>(json: &mut Json<S>, limit: usize) -> Result<String> {
    json.string(limit).map_err(|error| {
        if error == Error::new(TOO_LONG) {
            return Error::new(format!("use at most {limit} bytes"));
        }
        error
    })
}

/// Text without control characters. A value can be empty.
fn optional_text<S: Source>(json: &mut Json<S>, limit: usize) -> Result<String> {
    let text = string(json, limit)?;
    if text.chars().any(char::is_control) {
        return Err(Error::new("a control character is not allowed"));
    }
    Ok(text)
}

fn text<S: Source>(json: &mut Json<S>, limit: usize) -> Result<String> {
    let text = optional_text(json, limit)?;
    if text.is_empty() {
        return Err(Error::new("the text is empty"));
    }
    Ok(text)
}

/// One level of a topic. The unique identifiers join the names with `-`, so a
/// name with this character could give the same identifier two times.
fn name<S: Source>(json: &mut Json<S>) -> Result<String> {
    let name = string(json, MAXIMUM_NAME_LENGTH)?;
    let is_allowed = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    if name.is_empty() || !name.bytes().all(is_allowed) {
        return Err(Error::new("use letters, digits and _ only"));
    }
    Ok(name)
}

fn number<S: Source>(json: &mut Json<S>) -> Result<f64> {
    let number = json.number()?;
    if !number.is_finite() {
        return Err(Error::new("the number is too large"));
    }
    Ok(number)
}

fn whole<S: Source>(json: &mut Json<S>, minimum: u32, maximum: u32) -> Result<u32> {
    let number = json.number()?;
    if number.fract() != 0.0 || !(f64::from(minimum)..=f64::from(maximum)).contains(&number) {
        let problem = format!("use a whole number from {minimum} to {maximum}");
        return Err(Error::new(problem));
    }
    Ok(number as u32)
}

fn port<S: Source>(json: &mut Json<S>) -> Result<u16> {
    Ok(whole(json, 1, 0xffff)? as u16)
}

fn period<S: Source>(json: &mut Json<S>) -> Result<Duration> {
    let seconds = whole(json, 1, MAXIMUM_PERIOD)?;
    Ok(Duration::from_secs(seconds.into()))
}

fn choice<S: Source, T: Copy>(json: &mut Json<S>, choices: &[(&str, T)]) -> Result<T> {
    let text = string(json, MAXIMUM_CHOICE_LENGTH)?;
    if let Some((_, value)) = choices.iter().find(|(name, _)| *name == text) {
        return Ok(*value);
    }
    let names: Vec<_> = choices.iter().map(|(name, _)| *name).collect();
    Err(Error::new(format!("use one of {}", names.join(", "))))
}

/// Reads an array of objects with different names.
fn list<S: Source, T>(
    json: &mut Json<S>,
    entry: &str,
    maximum: usize,
    name: fn(&T) -> &str,
    mut read: impl FnMut(&mut Json<S>, &mut String) -> Result<T>,
) -> Result<Vec<T>> {
    let mut items = Vec::<T>::new();
    json.array(|json| {
        let mut found = String::new();
        let result = if items.len() == maximum {
            Err(Error::new(format!("more than {maximum} of them")))
        } else {
            read(json, &mut found)
        };
        let result = result.and_then(|item| {
            if items.iter().any(|other| name(other) == name(&item)) {
                return Err(Error::new("another one has this name"));
            }
            Ok(item)
        });
        match result {
            Ok(item) => items.push(item),
            Err(error) => {
                let number = items.len() + 1;
                return Err(error.within(&if found.is_empty() {
                    format!("{entry} {number}")
                } else {
                    format!("{entry} {number} ({found})")
                }));
            }
        }
        Ok(())
    })?;
    if items.is_empty() {
        return Err(Error::new("the list is empty"));
    }
    Ok(items)
}

impl Configuration {
    pub fn read(source: impl Source) -> Result<Self> {
        let mut json = Json::new(source);
        let (mut broker, mut devices) = (None, None);
        let mut topic_prefix = String::from("modbus");
        let mut discovery = true;
        let mut longest_period = Duration::from_secs(60);
        members(&mut json, |json, key| {
            match key {
                "broker" => broker = Some(Broker::read(json)?),
                "topic_prefix" => topic_prefix = name(json)?,
                "discovery" => discovery = json.optional_boolean()?.ok_or(NOT_A_BOOLEAN)?,
                "longest_period" => longest_period = period(json)?,
                "devices" => devices = Some(Device::read_all(json)?),
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        json.finish()?;
        Ok(Self {
            broker: required(broker, "broker")?,
            topic_prefix,
            discovery,
            longest_period,
            devices: required(devices, "devices")?,
        })
    }
}

const NOT_A_BOOLEAN: wasm_response::Error = wasm_response::Error::InvalidResponse;

impl Broker {
    fn read<S: Source>(json: &mut Json<S>) -> Result<Self> {
        let mut broker = Self::default();
        members(json, |json, key| {
            match key {
                "host" => broker.host = text(json, MAXIMUM_ADDRESS_LENGTH)?,
                "port" => broker.port = Some(port(json)?),
                "secure" => broker.secure = json.optional_boolean()?.ok_or(NOT_A_BOOLEAN)?,
                "client_identifier" => {
                    broker.client_identifier = text(json, MAXIMUM_CLIENT_IDENTIFIER_LENGTH)?;
                }
                "user_name" => broker.user_name = text(json, MAXIMUM_CREDENTIAL_LENGTH)?,
                "password" => broker.password = text(json, MAXIMUM_CREDENTIAL_LENGTH)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        if broker.host.is_empty() {
            return Err(Error::new("missing").within("host"));
        }
        if broker.user_name.is_empty() && !broker.password.is_empty() {
            return Err(Error::new("missing, but there is a password").within("user_name"));
        }
        Ok(broker)
    }
}

impl Device {
    fn read_all<S: Source>(json: &mut Json<S>) -> Result<Vec<Self>> {
        let mut free = MAXIMUM_REGISTERS;
        list(
            json,
            "device",
            MAXIMUM_DEVICES,
            |device: &Self| &device.name,
            |json, name| {
                let mut device = Self::read(json, name, free)?;
                free -= device.registers.len();
                let key = |register: &Register| (register.kind, register.address);
                device.registers.sort_by_key(key);
                // Most of the time, this is a copy with an address that was
                // not changed.
                let registers = &device.registers;
                let twice = registers.iter().enumerate().find_map(|(index, first)| {
                    let mut others = registers[index + 1..].iter();
                    let same = |second: &&Register| {
                        key(first) == key(second) && first.value_type == second.value_type
                    };
                    others.find(same).map(|second| (first, second))
                });
                if let Some((first, second)) = twice {
                    let (first, second) = (&first.name, &second.name);
                    let problem = format!("{first} and {second} read the same value");
                    return Err(Error::new(problem).within("registers"));
                }
                Ok(device)
            },
        )
    }

    fn read<S: Source>(json: &mut Json<S>, found: &mut String, free: usize) -> Result<Self> {
        let (mut address, mut registers) = (None, None);
        let (mut unit, mut tcp_port) = (1, 502);
        members(json, |json, key| {
            match key {
                "name" => *found = name(json)?,
                "address" => address = Some(text(json, MAXIMUM_ADDRESS_LENGTH)?),
                "port" => tcp_port = port(json)?,
                "unit" => unit = whole(json, 0, 255)? as u8,
                "registers" => {
                    registers = Some(list(
                        json,
                        "register",
                        free,
                        |register: &Register| &register.name,
                        Register::read,
                    )?);
                }
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(Self {
            name: required(Some(found.clone()).filter(|name| !name.is_empty()), "name")?,
            address: required(address, "address")?,
            port: tcp_port,
            unit,
            registers: required(registers, "registers")?,
        })
    }
}

impl Register {
    fn read<S: Source>(json: &mut Json<S>, found: &mut String) -> Result<Self> {
        let (mut kind, mut address, mut value_type, mut word_order) = (None, None, None, None);
        let (mut scale, mut offset) = (None, None);
        let (mut label, mut unit) = (String::new(), String::new());
        let mut time = Duration::from_secs(10);
        members(json, |json, key| {
            match key {
                "name" => *found = name(json)?,
                "label" => label = optional_text(json, MAXIMUM_LABEL_LENGTH)?,
                "kind" => {
                    let choices = [
                        ("holding", Kind::Holding),
                        ("input", Kind::Input),
                        ("coil", Kind::Coil),
                        ("discrete", Kind::Discrete),
                    ];
                    kind = Some(choice(json, &choices)?);
                }
                "address" => address = Some(whole(json, 0, 0xffff)? as u16),
                "type" => {
                    let choices = [
                        ("u16", Type::U16),
                        ("i16", Type::I16),
                        ("u32", Type::U32),
                        ("i32", Type::I32),
                        ("f32", Type::F32),
                    ];
                    value_type = Some(choice(json, &choices)?);
                }
                "word_order" => {
                    let choices = [("high_first", false), ("low_first", true)];
                    word_order = Some(choice(json, &choices)?);
                }
                "scale" => {
                    scale = Some(number(json)?).filter(|scale| *scale != 0.0);
                    if scale.is_none() {
                        return Err(Error::new("zero makes each value equal"));
                    }
                }
                "offset" => offset = Some(number(json)?),
                "unit" => unit = optional_text(json, MAXIMUM_UNIT_LENGTH)?,
                "period" => time = period(json)?,
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        let name = required(Some(found.clone()).filter(|name| !name.is_empty()), "name")?;
        let kind = required(kind, "kind")?;
        let address = required(address, "address")?;
        if name == AVAILABILITY {
            return Err(Error::new("the service uses this name").within("name"));
        }
        if kind.is_bit() {
            for (is_present, key) in [
                (value_type.is_some(), "type"),
                (scale.is_some(), "scale"),
                (offset.is_some(), "offset"),
                (!unit.is_empty(), "unit"),
            ] {
                if is_present {
                    return Err(Error::new("a coil or a discrete input has none").within(key));
                }
            }
            value_type = Some(Type::Bit);
        }
        if label.is_empty() {
            label.clone_from(&name);
        }
        let register = Self {
            name,
            label,
            kind,
            address,
            value_type: required(value_type, "type")?,
            low_word_first: word_order.unwrap_or_default(),
            scale: scale.unwrap_or(1.0),
            offset: offset.unwrap_or(0.0),
            unit,
            period: time,
        };
        if word_order.is_some() && register.width() == 1 {
            return Err(Error::new("only a 32-bit type has a word order").within("word_order"));
        }
        if u32::from(address) + register.width() > 0x1_0000 {
            return Err(Error::new("the value ends after the last address").within("address"));
        }
        Ok(register)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use wasm_response::json::SliceSource;

    const REGISTER: &str = r#"{"name": "a", "kind": "holding", "address": 0, "type": "u16"}"#;

    pub(crate) fn read(text: &str) -> Result<Configuration> {
        Configuration::read(SliceSource::new(text.as_bytes()))
    }

    fn with_registers(registers: &str) -> String {
        format!(
            r#"{{"broker": {{"host": "b"}}, "devices": [
                {{"name": "meter", "address": "m", "registers": [{registers}]}}]}}"#
        )
    }

    #[test]
    fn the_example_of_the_readme_is_valid() {
        let readme = include_str!("../README.md");
        let example = readme.split("```json\n").nth(1).unwrap();
        let configuration = read(example.split("```").next().unwrap()).unwrap();
        assert_eq!(configuration.broker.user_name, "modbus");
        assert_eq!(configuration.longest_period.as_secs(), 60);
        let device = &configuration.devices[0];
        assert_eq!((device.port, device.unit), (502, 1));
        let addresses: Vec<_> = device
            .registers
            .iter()
            .map(|register| (register.kind, register.address))
            .collect();
        assert!(addresses.is_sorted());
    }

    #[test]
    fn a_wrong_file_names_the_entry() {
        let second = |entry: &str| with_registers(&format!("{REGISTER}, {{{entry}}}"));
        for (text, expected) in [
            (
                second(r#""kind": "holding", "name": "power", "type": "u64""#),
                "devices, device 1 (meter), registers, register 2 (power), type: \
                 use one of u16, i16, u32, i32, f32",
            ),
            (
                second(r#""name": "a", "kind": "input", "address": 0, "type": "u16""#),
                "devices, device 1 (meter), registers, register 2 (a): another one has this name",
            ),
            (
                second(r#""adress": 1"#),
                "devices, device 1 (meter), registers, register 2, adress: unknown key",
            ),
            ("{".into(), "not valid JSON, or a value of another type"),
            (
                second(r#""name": "b", "kind": "holding", "address": 0, "type": "u16""#),
                "devices, device 1 (meter), registers: a and b read the same value",
            ),
            (r#"{"broker": {}}"#.into(), "broker, host: missing"),
            (r#"{"broker": {"host": "b"}}"#.into(), "devices: missing"),
            (
                with_registers(""),
                "devices, device 1 (meter), registers: the list is empty",
            ),
        ] {
            assert_eq!(read(&text).unwrap_err().to_string(), expected);
        }
        for (entry, key, problem) in [
            (r#""name": "a-b""#, "name", "use letters"),
            (
                r#""name": "availability", "kind": "coil", "address": 1"#,
                "name",
                "the service",
            ),
            (r#""name": "b", "kind": "coil""#, "address", "missing"),
            (
                r#""name": "b", "kind": "input", "address": 1"#,
                "type",
                "missing",
            ),
            (
                r#""name": "b", "kind": "coil", "address": 1, "scale": 2"#,
                "scale",
                "a coil",
            ),
            (r#""name": "b", "scale": 0"#, "scale", "zero"),
            (
                r#""name": "b", "offset": 1e999"#,
                "offset",
                "the number is too large",
            ),
            (
                r#""name": "b", "address": 65536"#,
                "address",
                "use a whole number",
            ),
            (
                r#""name": "b", "period": 1.5"#,
                "period",
                "use a whole number",
            ),
            (r#""name": "b", "label": 1"#, "label", "not valid JSON, or"),
            (
                r#""name": "b", "kind": "input", "address": 65535, "type": "f32""#,
                "address",
                "the value ends",
            ),
            (
                r#""name": "b", "kind": "input", "address": 1, "type": "u16", "word_order": "low_first""#,
                "word_order",
                "only a 32-bit",
            ),
        ] {
            let error = read(&second(entry)).unwrap_err().to_string();
            let start = "devices, device 1 (meter), registers, register 2";
            assert!(error.starts_with(start), "{error}");
            assert!(error.contains(&format!(", {key}: {problem}")), "{error}");
        }
    }

    #[test]
    fn a_text_has_a_limit_in_bytes() {
        for (key, limit) in [
            ("host", MAXIMUM_ADDRESS_LENGTH),
            ("client_identifier", MAXIMUM_CLIENT_IDENTIFIER_LENGTH),
            ("password", MAXIMUM_CREDENTIAL_LENGTH),
        ] {
            let broker = |length| {
                let value = "a".repeat(length);
                let host = if key == "host" {
                    ""
                } else {
                    r#""host": "b", "#
                };
                let user = r#""user_name": "u", "#;
                read(&format!(
                    r#"{{"broker": {{{host}{user}"{key}": "{value}"}}, "devices": [
                        {{"name": "m", "address": "m", "registers": [{REGISTER}]}}]}}"#
                ))
            };
            assert!(broker(limit).is_ok(), "{key}");
            assert_eq!(
                broker(limit + 1).unwrap_err().to_string(),
                format!("broker, {key}: use at most {limit} bytes")
            );
        }
    }

    #[test]
    fn the_file_has_a_limit_of_registers() {
        let registers: Vec<_> = (0..=MAXIMUM_REGISTERS)
            .map(|number| {
                format!(r#"{{"name": "r{number}", "kind": "coil", "address": {number}}}"#)
            })
            .collect();
        assert!(read(&with_registers(&registers[1..].join(","))).is_ok());
        let error = read(&with_registers(&registers.join(","))).unwrap_err();
        assert!(
            error
                .to_string()
                .ends_with("register 33: more than 32 of them")
        );
    }
}
