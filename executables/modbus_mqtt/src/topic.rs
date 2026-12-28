//! The topics, and the discovery messages of Home Assistant.

use crate::{
    configuration::{Configuration, Device},
    register::Register,
};
use mqtt_service::topic::Topics;
use std::{fmt::Write, string::String};
use wasm_response::json::push_string;

/// The payloads of the availability of a device.
pub const AVAILABLE: &str = "available";
pub const UNAVAILABLE: &str = "unavailable";

pub fn topics<'a>(configuration: &'a Configuration, device: &'a Device) -> Topics<'a> {
    Topics {
        prefix: &configuration.topic_prefix,
        device: &device.name,
        version: env!("CARGO_PKG_VERSION"),
    }
}

/// The topic and the payload that describe `register` to Home Assistant.
pub fn discovery(
    configuration: &Configuration,
    device: &Device,
    register: &Register,
) -> (String, String) {
    let component = if register.kind.is_bit() {
        "binary_sensor"
    } else {
        "sensor"
    };
    // Home Assistant shows the value as unavailable when the service stops.
    // The MQTT device has no last will that could say it.
    let expiry = 2 * configuration.longest_period.max(register.period).as_secs();
    let mut members = String::new();
    let _ = write!(
        members,
        ",\"payload_available\":\"{AVAILABLE}\",\"payload_not_available\":\"{UNAVAILABLE}\",\
         \"expire_after\":{expiry}"
    );
    if !register.unit.is_empty() {
        members.push_str(",\"unit_of_measurement\":");
        push_string(&mut members, &register.unit);
    }
    topics(configuration, device).discovery(component, &register.name, &register.label, &members)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::configuration::{MAXIMUM_UNIT_LENGTH, tests::read};
    use mqtt_service::configuration::{MAXIMUM_LABEL_LENGTH, MAXIMUM_NAME_LENGTH};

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
            concat!(
                r#"{"name":"Line \"1\"","~":"modbus/meter","unique_id":"modbus-meter-volts","#,
                r#""state_topic":"~/volts","availability_topic":"~/availability","#,
                r#""payload_available":"available","payload_not_available":"unavailable","#,
                r#""expire_after":120,"unit_of_measurement":"V","#,
                r#""device":{"identifiers":["modbus-meter"],"name":"meter","sw_version":""#,
                env!("CARGO_PKG_VERSION"),
                r#""}}"#
            )
        );
        let (topic, payload) = discovery(&configuration, device, &device.registers[0]);
        assert_eq!(
            topic,
            "homeassistant/binary_sensor/modbus-meter/pump/config"
        );
        assert!(
            payload.starts_with(
                r#"{"name":"pump","~":"modbus/meter","unique_id":"modbus-meter-pump""#
            )
        );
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
