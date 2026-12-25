//! The topics, and the discovery messages of Home Assistant.

use crate::{
    configuration::{Configuration, Device},
    register::Register,
};
use std::{fmt::Write, format, string::String};
use wasm_response::json::push_string;

/// The last level of the topic that says whether a device answers.
pub const AVAILABILITY: &str = "availability";
pub const AVAILABLE: &str = "available";
pub const UNAVAILABLE: &str = "unavailable";
/// The payload that makes Home Assistant show an unknown state.
pub const UNKNOWN: &str = "None";

pub fn availability(configuration: &Configuration, device: &Device) -> String {
    format!(
        "{}/{}/{AVAILABILITY}",
        configuration.topic_prefix, device.name
    )
}

pub fn value(configuration: &Configuration, device: &Device, register: &Register) -> String {
    let prefix = &configuration.topic_prefix;
    format!("{prefix}/{}/{}", device.name, register.name)
}

/// The topic and the payload that describe `register` to Home Assistant. The
/// unique identifier comes from the names only, so a new label, address or
/// unit keeps the entity and its history.
pub fn discovery(
    configuration: &Configuration,
    device: &Device,
    register: &Register,
) -> (String, String) {
    let device_identifier = format!("{}-{}", configuration.topic_prefix, device.name);
    let component = if register.kind.is_bit() {
        "binary_sensor"
    } else {
        "sensor"
    };
    let topic = format!(
        "homeassistant/{component}/{device_identifier}/{}/config",
        register.name
    );
    // Home Assistant shows the value as unavailable when the service stops.
    // The MQTT device has no last will that could say it.
    let expiry = 2 * configuration.longest_period.max(register.period).as_secs();
    let mut payload = String::from("{\"name\":");
    push_string(&mut payload, &register.label);
    if !register.unit.is_empty() {
        payload.push_str(",\"unit_of_measurement\":");
        push_string(&mut payload, &register.unit);
    }
    // The names have no character that needs an escape.
    let _ = write!(
        payload,
        ",\"unique_id\":\"{device_identifier}-{}\",\"state_topic\":\"{}\",\
         \"availability_topic\":\"{}\",\"payload_available\":\"{AVAILABLE}\",\
         \"payload_not_available\":\"{UNAVAILABLE}\",\"expire_after\":{expiry},\
         \"device\":{{\"identifiers\":[\"{device_identifier}\"],\"name\":\"{}\"}}}}",
        register.name,
        value(configuration, device, register),
        availability(configuration, device),
        device.name,
    );
    (topic, payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::configuration::{
        MAXIMUM_LABEL_LENGTH, MAXIMUM_NAME_LENGTH, MAXIMUM_UNIT_LENGTH, tests::read,
    };

    #[test]
    fn discovery_describes_a_sensor_and_a_binary_sensor() {
        let configuration = read(
            r#"{"broker": {"host": "b"}, "devices": [{"name": "meter", "address": "m",
                "registers": [
                {"name": "pump", "kind": "coil", "address": 3, "period": 90},
                {"name": "volts", "label": "Line \"1\"", "kind": "input", "address": 0,
                 "type": "u16", "unit": "V"}]}]}"#,
        )
        .unwrap();
        let device = &configuration.devices[0];
        let (topic, payload) = discovery(&configuration, device, &device.registers[1]);
        assert_eq!(topic, "homeassistant/sensor/modbus-meter/volts/config");
        assert_eq!(
            payload,
            r#"{"name":"Line \"1\"","unit_of_measurement":"V","unique_id":"modbus-meter-volts","state_topic":"modbus/meter/volts","availability_topic":"modbus/meter/availability","payload_available":"available","payload_not_available":"unavailable","expire_after":120,"device":{"identifiers":["modbus-meter"],"name":"meter"}}"#
        );
        let (topic, payload) = discovery(&configuration, device, &device.registers[0]);
        assert_eq!(
            topic,
            "homeassistant/binary_sensor/modbus-meter/pump/config"
        );
        assert!(payload.starts_with(r#"{"name":"pump","unique_id":"modbus-meter-pump""#));
        assert!(payload.contains(r#""expire_after":180"#));
    }

    /// The MQTT device refuses a command of more than 1 KiB.
    #[test]
    fn the_longest_discovery_message_fits_in_the_mqtt_device() {
        let name = "n".repeat(MAXIMUM_NAME_LENGTH);
        let label = "\\\"".repeat(MAXIMUM_LABEL_LENGTH);
        let unit = "\\\"".repeat(MAXIMUM_UNIT_LENGTH);
        let configuration = read(&format!(
            r#"{{"broker": {{"host": "b"}}, "topic_prefix": "{name}", "longest_period": 86400,
                "devices": [{{"name": "{name}", "address": "m", "registers": [
                {{"name": "{name}", "label": "{label}", "unit": "{unit}", "kind": "input",
                  "address": 0, "type": "u16"}}]}}]}}"#
        ))
        .unwrap();
        let device = &configuration.devices[0];
        let (topic, payload) = discovery(&configuration, device, &device.registers[0]);
        // The header of a publication has 6 bytes.
        assert!(topic.len() + payload.len() + 6 <= 1024);
    }
}
