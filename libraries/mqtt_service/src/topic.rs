//! The topics of one device, and the discovery messages of Home Assistant.

use std::{fmt::Write, format, string::String};
use wasm_response::json::push_string;

/// The last level of the topic that says whether the values are current.
const AVAILABILITY: &str = "availability";
/// The payloads of the availability. Home Assistant expects them.
pub const ONLINE: &str = "online";
pub const OFFLINE: &str = "offline";
/// The payloads of a value with two states. Home Assistant expects them.
pub const ON: &str = "ON";
pub const OFF: &str = "OFF";

/// The payload of a value that the service cannot read now. Home Assistant shows
/// the state as unknown instead of the last value.
pub const UNKNOWN: &str = "None";

pub const fn state(is_on: bool) -> &'static str {
    if is_on { ON } else { OFF }
}

/// Whether a service uses `name` for a topic of its own. A value cannot have it.
pub fn is_reserved(name: &str) -> bool {
    name == AVAILABILITY
}

/// The topics of a device start with `<prefix>/<device>`. The two texts come
/// from [`crate::configuration::name`], so they need no escape.
#[derive(Clone, Copy)]
pub struct Topics<'a> {
    pub prefix: &'a str,
    pub device: &'a str,
    /// The version of the package. Home Assistant shows it on the page of the
    /// device, so an update is visible there.
    pub version: &'a str,
}

impl Topics<'_> {
    pub fn value(&self, name: &str) -> String {
        format!("{}/{}/{name}", self.prefix, self.device)
    }

    pub fn availability(&self) -> String {
        self.value(AVAILABILITY)
    }

    /// The topic and the payload that describe a value to Home Assistant.
    /// `component` is its kind there, for example `sensor`. `members` are more
    /// members of the JSON object, each one with a comma before it. In these
    /// members, `~` at the start of a topic means `<prefix>/<device>`.
    ///
    /// The unique identifier comes from the names only, so a new label or unit
    /// keeps the entity and its history.
    pub fn discovery(
        &self,
        component: &str,
        name: &str,
        label: &str,
        members: &str,
    ) -> (String, String) {
        let Self {
            prefix,
            device,
            version,
        } = self;
        let topic = format!("homeassistant/{component}/{prefix}-{device}/{name}/config");
        let mut payload = String::from("{\"name\":");
        push_string(&mut payload, label);
        let _ = write!(
            payload,
            ",\"~\":\"{prefix}/{device}\",\"unique_id\":\"{prefix}-{device}-{name}\",\
             \"state_topic\":\"~/{name}\",\"availability_topic\":\"~/{AVAILABILITY}\"{members},\
             \"device\":{{\"identifiers\":[\"{prefix}-{device}\"],\"name\":\"{device}\",\
             \"sw_version\":\"{version}\"}}}}",
        );
        (topic, payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::configuration::{MAXIMUM_LABEL_LENGTH, MAXIMUM_NAME_LENGTH};

    /// The rest is for the members that a service adds.
    #[test]
    fn the_longest_discovery_message_leaves_250_bytes_of_the_mqtt_device() {
        let name = "n".repeat(MAXIMUM_NAME_LENGTH);
        let topics = Topics {
            prefix: &name,
            device: &name,
            version: "100.100.100",
        };
        let label = "\"".repeat(MAXIMUM_LABEL_LENGTH);
        let (topic, payload) = topics.discovery("binary_sensor", &name, &label, "");
        // The header of a publication has 6 bytes.
        assert!(topic.len() + payload.len() + 6 + 250 <= 1024);
    }

    #[test]
    fn discovery_describes_a_value() {
        let topics = Topics {
            prefix: "xila",
            device: "garage",
            version: "1.2.3",
        };
        assert_eq!(topics.availability(), "xila/garage/availability");
        assert!(is_reserved("availability") && !is_reserved("light"));
        assert_eq!(
            topics.discovery("switch", "light", "The \"light\"", ",\"command_topic\":\"~/light/set\""),
            (
                "homeassistant/switch/xila-garage/light/config".into(),
                r#"{"name":"The \"light\"","~":"xila/garage","unique_id":"xila-garage-light","state_topic":"~/light","availability_topic":"~/availability","command_topic":"~/light/set","device":{"identifiers":["xila-garage"],"name":"garage","sw_version":"1.2.3"}}"#.into()
            )
        );
    }
}
