//! The configuration file. Each error names the entry that is wrong.

use crate::register::{Kind, Register, Type};
use mqtt_service::{
    configuration::{
        Broker, Error, Json, MAXIMUM_ADDRESS_LENGTH, MAXIMUM_LABEL_LENGTH, Result, boolean, choice,
        list, members, name, optional_text, period, required, text, whole,
    },
    topic::is_reserved,
};
use std::{format, string::String, time::Duration, vec::Vec};
use wasm_response::json::Source;

/// The most devices in one file.
pub const MAXIMUM_DEVICES: usize = 8;
/// The most registers in one file, for all devices together.
pub const MAXIMUM_REGISTERS: usize = 32;
pub const MAXIMUM_UNIT_LENGTH: usize = 16;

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

#[derive(Debug)]
pub struct Device {
    pub name: String,
    pub address: String,
    pub port: u16,
    pub unit: u8,
    /// In the order of the tables and the addresses.
    pub registers: Vec<Register>,
}

fn number<S: Source>(json: &mut Json<S>) -> Result<f64> {
    let number = json.number()?;
    if !number.is_finite() {
        return Err(Error::new("the number is too large"));
    }
    Ok(number)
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
                "discovery" => discovery = boolean(json)?,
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
        let (mut unit, mut port) = (1, 502);
        members(json, |json, key| {
            match key {
                "name" => *found = name(json)?,
                "address" => address = Some(text(json, MAXIMUM_ADDRESS_LENGTH)?),
                "port" => port = whole(json, 1, 0xffff)? as u16,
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
            port,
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
        if is_reserved(&name) {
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
