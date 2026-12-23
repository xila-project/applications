//! Entity states of the Home Assistant REST API, the domains that decide
//! the controls, and the streaming parser of a state answer.
//!
//! `GET /api/states/<entity_id>` answers one object: the entity identifier,
//! its state, and its attributes. Only the attributes the application shows
//! are kept; the rest is skipped while streaming.

use crate::climate::Climate;
use crate::configuration::domain_of;
use crate::error::{Error, Result};
use crate::json::{Reader, Source};
use std::{format, string::String};

/// Longest state string kept, such as `unavailable`.
pub const MAXIMUM_STATE_LENGTH: usize = 32;
/// Longest friendly name kept.
pub const MAXIMUM_NAME_LENGTH: usize = 64;
/// Longest unit of measurement kept.
pub const MAXIMUM_UNIT_LENGTH: usize = 16;
/// Longest media title or artist kept.
pub const MAXIMUM_MEDIA_LENGTH: usize = 128;

/// The domain of an entity, from the part before the dot of its identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Domain {
    Light,
    Switch,
    InputBoolean,
    Scene,
    Script,
    Sensor,
    BinarySensor,
    MediaPlayer,
    Climate,
    Cover,
    /// A domain the application shows as a plain value.
    Other,
}

impl Domain {
    pub fn parse(entity_id: &str) -> Self {
        match domain_of(entity_id) {
            "light" => Self::Light,
            "switch" => Self::Switch,
            "input_boolean" => Self::InputBoolean,
            "scene" => Self::Scene,
            "script" => Self::Script,
            "sensor" => Self::Sensor,
            "binary_sensor" => Self::BinarySensor,
            "media_player" => Self::MediaPlayer,
            "climate" => Self::Climate,
            "cover" => Self::Cover,
            _ => Self::Other,
        }
    }

    /// Whether the picker offers the domain: the domains the application
    /// shows with controls or as a value.
    pub fn is_supported(&self) -> bool {
        !matches!(self, Self::Other)
    }

    /// Whether the domain is a value only, without controls.
    pub fn is_value_only(&self) -> bool {
        matches!(self, Self::Sensor | Self::BinarySensor | Self::Other)
    }
}

/// A control shown on an entity card. Each control calls one service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// `toggle`, for lights, switches and input booleans.
    Toggle,
    /// `turn_on`, for scenes and scripts.
    TurnOn,
    PlayPause,
    NextTrack,
    PreviousTrack,
    VolumeUp,
    VolumeDown,
    /// One step of the target of a thermostat. Fast taps send one value.
    TemperatureDown,
    TemperatureUp,
    Open,
    Stop,
    Close,
}

impl Control {
    /// The Home Assistant service the control calls, in the domain of the
    /// entity.
    pub fn service(&self) -> &'static str {
        match self {
            Self::Toggle => "toggle",
            Self::TurnOn => "turn_on",
            Self::PlayPause => "media_play_pause",
            Self::NextTrack => "media_next_track",
            Self::PreviousTrack => "media_previous_track",
            Self::VolumeUp => "volume_up",
            Self::VolumeDown => "volume_down",
            Self::TemperatureDown | Self::TemperatureUp => "set_temperature",
            Self::Open => "open_cover",
            Self::Stop => "stop_cover",
            Self::Close => "close_cover",
        }
    }

    /// Whether the entity has the control, from its `supported_features`
    /// bits. An entity without the attribute keeps every control.
    pub fn is_offered(&self, supported_features: Option<u32>) -> bool {
        // The `CoverEntityFeature` values of Home Assistant.
        let bit = match self {
            Self::Open => 1,
            Self::Close => 2,
            Self::Stop => 8,
            _ => return true,
        };
        supported_features.is_none_or(|features| features & bit != 0)
    }
}

/// The controls of a domain, in the order they show on the card.
pub fn controls(domain: Domain) -> &'static [Control] {
    match domain {
        Domain::Light | Domain::Switch | Domain::InputBoolean => &[Control::Toggle],
        Domain::Scene | Domain::Script => &[Control::TurnOn],
        Domain::MediaPlayer => &[
            Control::PreviousTrack,
            Control::PlayPause,
            Control::NextTrack,
            Control::VolumeDown,
            Control::VolumeUp,
        ],
        Domain::Climate => &[Control::TemperatureDown, Control::TemperatureUp],
        Domain::Cover => &[Control::Open, Control::Stop, Control::Close],
        Domain::Sensor | Domain::BinarySensor | Domain::Other => &[],
    }
}

/// One entity state, with only the attributes the application shows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EntityState {
    pub entity_id: String,
    pub state: String,
    /// `attributes.friendly_name`.
    pub friendly_name: Option<String>,
    /// `attributes.unit_of_measurement`.
    pub unit_of_measurement: Option<String>,
    /// `attributes.media_title`.
    pub media_title: Option<String>,
    /// `attributes.media_artist`.
    pub media_artist: Option<String>,
    /// `attributes.volume_level`, from 0 to 1.
    pub volume_level: Option<f64>,
    /// The temperature attributes of a thermostat.
    pub climate: Climate,
    /// `attributes.supported_features`.
    pub supported_features: Option<u32>,
}

impl EntityState {
    /// The name shown on the card: the friendly name, else the identifier.
    pub fn display_name(&self) -> &str {
        self.friendly_name.as_deref().unwrap_or(&self.entity_id)
    }

    /// The value line: the state, with its unit when it has one.
    pub fn value_text(&self) -> String {
        match &self.unit_of_measurement {
            Some(unit) if !unit.is_empty() => format!("{} {}", self.state, unit),
            _ => self.state.clone(),
        }
    }

    /// The media line: the artist and the title, when the player has them.
    /// An empty artist or title counts as absent.
    pub fn media_text(&self) -> Option<String> {
        let artist = self.media_artist.as_deref().filter(|text| !text.is_empty());
        let title = self.media_title.as_deref().filter(|text| !text.is_empty());
        match (artist, title) {
            (Some(artist), Some(title)) => Some(format!("{artist} - {title}")),
            (Some(artist), None) => Some(String::from(artist)),
            (None, Some(title)) => Some(String::from(title)),
            (None, None) => None,
        }
    }

    /// The volume as a percentage, such as `40 %`, when the player reports it.
    pub fn volume_text(&self) -> Option<String> {
        self.volume_level
            .filter(|level| level.is_finite())
            .map(|level| format!("{:.0} %", level.clamp(0.0, 1.0) * 100.0))
    }
}

/// Parses a state answer. The reader must sit at the start of the object.
pub fn parse<S: Source>(reader: &mut Reader<S>) -> Result<EntityState> {
    let mut entity_id = None;
    let mut state = None;
    let mut attributes = EntityState::default();
    reader.object(|reader, key| {
        match key {
            "entity_id" => {
                entity_id = Some(reader.string(crate::configuration::MAXIMUM_ENTITY_ID_LENGTH)?)
            }
            // A long state or attribute truncates instead of failing the entity.
            "state" => state = Some(reader.truncated_string(MAXIMUM_STATE_LENGTH)?),
            "attributes" => parse_attributes(reader, &mut attributes)?,
            _ => reader.skip()?,
        }
        Ok(())
    })?;
    reader.finish()?;
    let entity_id = entity_id.ok_or(Error::InvalidResponse)?;
    let state = state.ok_or(Error::InvalidResponse)?;
    Ok(EntityState {
        entity_id,
        state,
        friendly_name: attributes.friendly_name,
        unit_of_measurement: attributes.unit_of_measurement,
        media_title: attributes.media_title,
        media_artist: attributes.media_artist,
        volume_level: attributes.volume_level,
        climate: attributes.climate,
        supported_features: attributes.supported_features,
    })
}

/// Parses the `attributes` object into `state`; only the shown attributes
/// are kept.
fn parse_attributes<S: Source>(reader: &mut Reader<S>, state: &mut EntityState) -> Result<()> {
    reader.object(|reader, key| {
        match key {
            "friendly_name" => {
                state.friendly_name = reader.optional_truncated_string(MAXIMUM_NAME_LENGTH)?
            }
            "unit_of_measurement" => {
                state.unit_of_measurement = reader.optional_truncated_string(MAXIMUM_UNIT_LENGTH)?
            }
            "media_title" => {
                state.media_title = reader.optional_truncated_string(MAXIMUM_MEDIA_LENGTH)?
            }
            "media_artist" => {
                state.media_artist = reader.optional_truncated_string(MAXIMUM_MEDIA_LENGTH)?
            }
            "volume_level" => state.volume_level = reader.optional_number()?,
            "current_temperature" => state.climate.current = temperature(reader)?,
            "temperature" => state.climate.target = temperature(reader)?,
            "target_temp_low" => state.climate.low = temperature(reader)?,
            "target_temp_high" => state.climate.high = temperature(reader)?,
            "min_temp" => state.climate.minimum = temperature(reader)?,
            "max_temp" => state.climate.maximum = temperature(reader)?,
            "target_temp_step" => state.climate.step = temperature(reader)?,
            "temperature_unit" => {
                state.climate.fahrenheit = reader
                    .optional_truncated_string(MAXIMUM_UNIT_LENGTH)?
                    .as_deref()
                    == Some("°F")
            }
            "supported_features" => {
                state.supported_features = reader.optional_number()?.map(|bits| bits as u32)
            }
            _ => reader.skip()?,
        }
        Ok(())
    })
}

/// A temperature, or `None` for `null` or another kind of value.
fn temperature<S: Source>(reader: &mut Reader<S>) -> Result<Option<f32>> {
    Ok(reader
        .optional_number()?
        .map(|value| value as f32)
        .filter(|value| value.is_finite()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::SliceSource;
    use std::string::String;

    fn parse_str(text: &str) -> Result<EntityState> {
        parse(&mut Reader::new(SliceSource::new(text.as_bytes())))
    }

    #[test]
    fn domains_map_to_their_controls() {
        assert_eq!(Domain::parse("light.living_room"), Domain::Light);
        assert_eq!(Domain::parse("switch.pump"), Domain::Switch);
        assert_eq!(
            Domain::parse("input_boolean.guest_mode"),
            Domain::InputBoolean
        );
        assert_eq!(Domain::parse("scene.movie_night"), Domain::Scene);
        assert_eq!(Domain::parse("script.morning"), Domain::Script);
        assert_eq!(Domain::parse("sensor.temperature"), Domain::Sensor);
        assert_eq!(Domain::parse("binary_sensor.door"), Domain::BinarySensor);
        assert_eq!(
            Domain::parse("media_player.television"),
            Domain::MediaPlayer
        );
        assert_eq!(Domain::parse("weather.home"), Domain::Other);
        assert!(Domain::Light.is_supported());
        assert!(Domain::MediaPlayer.is_supported());
        assert!(!Domain::Other.is_supported());
        assert_eq!(controls(Domain::Light), &[Control::Toggle]);
        assert_eq!(controls(Domain::Switch), &[Control::Toggle]);
        assert_eq!(controls(Domain::InputBoolean), &[Control::Toggle]);
        assert_eq!(controls(Domain::Scene), &[Control::TurnOn]);
        assert_eq!(controls(Domain::Script), &[Control::TurnOn]);
        assert_eq!(
            controls(Domain::MediaPlayer),
            &[
                Control::PreviousTrack,
                Control::PlayPause,
                Control::NextTrack,
                Control::VolumeDown,
                Control::VolumeUp
            ]
        );
        assert!(controls(Domain::Sensor).is_empty());
        assert!(controls(Domain::BinarySensor).is_empty());
        assert!(controls(Domain::Other).is_empty());
        assert_eq!(Domain::parse("climate.office"), Domain::Climate);
        assert_eq!(Domain::parse("cover.garage"), Domain::Cover);
        assert!(Domain::Climate.is_supported() && Domain::Cover.is_supported());
        assert_eq!(
            controls(Domain::Climate),
            &[Control::TemperatureDown, Control::TemperatureUp]
        );
        assert_eq!(
            controls(Domain::Cover),
            &[Control::Open, Control::Stop, Control::Close]
        );
        assert_eq!(Control::TemperatureUp.service(), "set_temperature");
        assert_eq!(Control::Open.service(), "open_cover");
        assert_eq!(Control::Stop.service(), "stop_cover");
        assert_eq!(Control::Close.service(), "close_cover");
        assert!(Control::Stop.is_offered(None));
        assert!(Control::Stop.is_offered(Some(11)));
        assert!(!Control::Stop.is_offered(Some(3)));
        assert!(Domain::Sensor.is_value_only());
        assert!(!Domain::Light.is_value_only());
        assert_eq!(Control::Toggle.service(), "toggle");
        assert_eq!(Control::TurnOn.service(), "turn_on");
        assert_eq!(Control::PlayPause.service(), "media_play_pause");
        assert_eq!(Control::NextTrack.service(), "media_next_track");
        assert_eq!(Control::PreviousTrack.service(), "media_previous_track");
        assert_eq!(Control::VolumeUp.service(), "volume_up");
        assert_eq!(Control::VolumeDown.service(), "volume_down");
    }

    #[test]
    fn parses_a_light_state() {
        let state = parse_str(include_str!("../tests/fixtures/light.json")).unwrap();
        assert_eq!(state.entity_id, "light.living_room");
        assert_eq!(state.state, "on");
        assert_eq!(state.display_name(), "Living room");
        assert_eq!(state.value_text(), "on");
        assert_eq!(state.media_text(), None);
        assert_eq!(state.volume_text(), None);
    }

    #[test]
    fn parses_a_sensor_state_with_its_unit() {
        let state = parse_str(include_str!("../tests/fixtures/sensor.json")).unwrap();
        assert_eq!(state.entity_id, "sensor.outdoor_temperature");
        assert_eq!(state.state, "21.5");
        assert_eq!(state.unit_of_measurement.as_deref(), Some("°C"));
        assert_eq!(state.value_text(), "21.5 °C");
        assert_eq!(state.display_name(), "Outdoor temperature");
    }

    #[test]
    fn parses_a_binary_sensor_state() {
        let state = parse_str(include_str!("../tests/fixtures/binary_sensor.json")).unwrap();
        assert_eq!(state.entity_id, "binary_sensor.front_door");
        assert_eq!(state.state, "off");
        assert_eq!(state.value_text(), "off");
    }

    #[test]
    fn parses_a_media_player_state() {
        let state = parse_str(include_str!("../tests/fixtures/media_player.json")).unwrap();
        assert_eq!(state.entity_id, "media_player.television");
        assert_eq!(state.state, "playing");
        assert_eq!(state.media_title.as_deref(), Some("The News"));
        assert_eq!(state.media_artist.as_deref(), Some("Channel One"));
        assert_eq!(
            state.media_text().as_deref(),
            Some("Channel One - The News")
        );
        assert_eq!(state.volume_level, Some(0.4));
        assert_eq!(state.volume_text().as_deref(), Some("40 %"));
    }

    #[test]
    fn parses_switch_input_boolean_scene_and_script_states() {
        let switch = parse_str(include_str!("../tests/fixtures/switch.json")).unwrap();
        assert_eq!(switch.entity_id, "switch.pump");
        assert_eq!(switch.state, "off");
        let input_boolean =
            parse_str(include_str!("../tests/fixtures/input_boolean.json")).unwrap();
        assert_eq!(input_boolean.entity_id, "input_boolean.guest_mode");
        assert_eq!(input_boolean.state, "on");
        let scene = parse_str(include_str!("../tests/fixtures/scene.json")).unwrap();
        assert_eq!(scene.entity_id, "scene.movie_night");
        let script = parse_str(include_str!("../tests/fixtures/script.json")).unwrap();
        assert_eq!(script.entity_id, "script.morning");
        assert_eq!(script.state, "on");
    }

    #[test]
    fn parses_a_thermostat_state() {
        let state = parse_str(include_str!("../tests/fixtures/climate.json")).unwrap();
        assert_eq!(state.state, "heat");
        assert_eq!(
            state.climate,
            Climate {
                current: Some(20.1),
                target: Some(21.5),
                minimum: Some(7.0),
                maximum: Some(35.0),
                step: Some(0.5),
                ..Climate::default()
            }
        );
        // A mode with a range has no single target.
        let state = parse_str(
            r#"{"entity_id": "climate.a", "state": "heat_cool", "attributes": {
                "temperature": null, "target_temp_low": 66, "target_temp_high": 74,
                "temperature_unit": "°F"}}"#,
        )
        .unwrap();
        assert_eq!(state.climate.target, None);
        assert_eq!(state.climate.target_text(), "66-74°");
        assert!(state.climate.fahrenheit);
    }

    #[test]
    fn parses_a_cover_state() {
        let state = parse_str(include_str!("../tests/fixtures/cover.json")).unwrap();
        assert_eq!(state.state, "closed");
        assert_eq!(state.supported_features, Some(3));
    }

    #[test]
    fn skips_attributes_it_does_not_show() {
        let state = parse_str(
            r#"{"entity_id": "light.porch", "state": "off", "attributes": {
                "friendly_name": "Porch", "brightness": 255, "rgb_color": [255, 244, 229],
                "supported_color_modes": ["onoff"], "effect_list": null, "effect": null,
                "restored": true, "supported_features": 44, "icon": "mdi:lightbulb"
            }, "last_changed": "2026-01-01T00:00:00.000000+00:00",
            "last_updated": "2026-01-01T00:00:00.000000+00:00",
            "context": {"id": "01J", "parent_id": null, "user_id": null}}"#,
        )
        .unwrap();
        assert_eq!(state.state, "off");
        assert_eq!(state.display_name(), "Porch");
        assert_eq!(state.unit_of_measurement, None);
    }

    #[test]
    fn media_text_uses_what_is_there() {
        let mut state = EntityState {
            entity_id: String::from("media_player.radio"),
            state: String::from("paused"),
            ..EntityState::default()
        };
        assert_eq!(state.media_text(), None);
        state.media_title = Some(String::from("Song"));
        assert_eq!(state.media_text().as_deref(), Some("Song"));
        state.media_artist = Some(String::from("Artist"));
        assert_eq!(state.media_text().as_deref(), Some("Artist - Song"));
        // An empty artist counts as absent: the title shows alone.
        state.media_artist = Some(String::new());
        assert_eq!(state.media_text().as_deref(), Some("Song"));
        state.volume_level = Some(1.0);
        assert_eq!(state.volume_text().as_deref(), Some("100 %"));
        state.volume_level = Some(7.5);
        assert_eq!(state.volume_text().as_deref(), Some("100 %"));
    }

    #[test]
    fn refuses_answers_that_are_not_a_state() {
        assert_eq!(parse_str("{}"), Err(Error::InvalidResponse));
        assert_eq!(
            parse_str(r#"{"entity_id": "light.a"}"#),
            Err(Error::InvalidResponse)
        );
        assert_eq!(
            parse_str(r#"{"entity_id": "light.a", "state": 3}"#),
            Err(Error::InvalidResponse)
        );
        assert_eq!(parse_str("[1, 2]"), Err(Error::InvalidResponse));
        assert_eq!(
            parse_str(r#"{"entity_id": "light.a", "state": "on", "attributes": 5}"#),
            Err(Error::InvalidResponse)
        );
        assert_eq!(
            parse_str(r#"{"entity_id": "light.a", "state": "on"} trailing"#),
            Err(Error::InvalidResponse)
        );
    }

    #[test]
    fn long_strings_truncate_on_a_character_boundary() {
        let long_name = std::format!(
            r#"{{"entity_id": "light.a", "state": "on", "attributes": {{"friendly_name": "{}"}}}}"#,
            "é".repeat(MAXIMUM_NAME_LENGTH)
        );
        let state = parse_str(&long_name).unwrap();
        assert_eq!(
            state.friendly_name.as_deref().map(str::len),
            Some(MAXIMUM_NAME_LENGTH)
        );
        let long_state = std::format!(
            r#"{{"entity_id": "light.a", "state": "{}", "attributes": {{}}}}"#,
            "y".repeat(MAXIMUM_STATE_LENGTH + 10)
        );
        assert_eq!(
            parse_str(&long_state).unwrap().state.len(),
            MAXIMUM_STATE_LENGTH
        );
        let long_title = std::format!(
            r#"{{"entity_id": "media_player.a", "state": "playing", "attributes": {{"media_title": "{}"}}}}"#,
            "曲".repeat(MAXIMUM_MEDIA_LENGTH)
        );
        let state = parse_str(&long_title).unwrap();
        // 128 bytes is not a 3-byte boundary of 曲, so the cut lands at 126.
        assert_eq!(
            state.media_title.as_deref().map(str::len),
            Some(MAXIMUM_MEDIA_LENGTH - MAXIMUM_MEDIA_LENGTH % 3)
        );
        // The entity identifier itself must still fit.
        let long_id = std::format!(r#"{{"entity_id": "{}", "state": "on"}}"#, "a.".repeat(40));
        assert_eq!(parse_str(&long_id), Err(Error::TooLarge));
    }

    #[test]
    fn reads_states_in_fragments() {
        // The same answer, byte by byte through the streaming reader.
        let text = include_str!("../tests/fixtures/sensor.json");
        let response =
            std::format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{text}");
        let (status, body) =
            crate::net::read_response(crate::net::tests::canned(&response, 1)).unwrap();
        assert_eq!(status, 200);
        let state = parse(&mut Reader::new(body)).unwrap();
        assert_eq!(state.entity_id, "sensor.outdoor_temperature");
        assert_eq!(state.value_text(), "21.5 °C");
    }
}
