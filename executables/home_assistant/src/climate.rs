//! The temperatures of a `climate` entity and the steps of its target.

use std::{format, string::String};

/// Target step when the entity gives none, in degrees Celsius.
const CELSIUS_STEP: f32 = 0.5;
/// Target step when the entity gives none, in degrees Fahrenheit.
const FAHRENHEIT_STEP: f32 = 1.0;

/// The temperature attributes of a state, in the unit of the server.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Climate {
    /// `attributes.current_temperature`.
    pub current: Option<f32>,
    /// `attributes.temperature`, absent in a mode that holds a range.
    pub target: Option<f32>,
    /// `attributes.target_temp_low`.
    pub low: Option<f32>,
    /// `attributes.target_temp_high`.
    pub high: Option<f32>,
    /// `attributes.min_temp`.
    pub minimum: Option<f32>,
    /// `attributes.max_temp`.
    pub maximum: Option<f32>,
    /// `attributes.target_temp_step`.
    pub step: Option<f32>,
    /// Whether `attributes.temperature_unit` is degrees Fahrenheit.
    pub fahrenheit: bool,
}

impl Climate {
    /// The target one step above or below `target`, inside the limits of the
    /// entity.
    pub fn stepped(&self, target: f32, up: bool) -> f32 {
        let step = self
            .step
            .filter(|step| *step > 0.0)
            .unwrap_or(if self.fahrenheit {
                FAHRENHEIT_STEP
            } else {
                CELSIUS_STEP
            });
        let mut next = if up { target + step } else { target - step };
        if let Some(maximum) = self.maximum {
            next = next.min(maximum);
        }
        if let Some(minimum) = self.minimum {
            next = next.max(minimum);
        }
        rounded(next) as f32
    }

    /// The target or the target range, such as `21.5°` or `19-23°`.
    pub fn target_text(&self) -> String {
        match (self.target, self.low, self.high) {
            (Some(target), _, _) => format!("{}°", rounded(target)),
            (None, Some(low), Some(high)) => format!("{}-{}°", rounded(low), rounded(high)),
            _ => String::from("-"),
        }
    }
}

/// A temperature without the noise of binary fractions, to two decimals.
pub fn rounded(temperature: f32) -> f64 {
    (f64::from(temperature) * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn climate() -> Climate {
        Climate {
            target: Some(21.0),
            minimum: Some(7.0),
            maximum: Some(21.2),
            step: Some(0.1),
            ..Climate::default()
        }
    }

    #[test]
    fn steps_stay_inside_the_limits() {
        let climate = climate();
        assert_eq!(climate.stepped(21.0, true), 21.1);
        assert_eq!(climate.stepped(21.1, true), 21.2);
        assert_eq!(climate.stepped(21.2, true), 21.2);
        assert_eq!(climate.stepped(7.0, false), 7.0);
    }

    #[test]
    fn a_missing_step_follows_the_unit() {
        let mut climate = Climate::default();
        assert_eq!(climate.stepped(20.0, false), 19.5);
        climate.fahrenheit = true;
        assert_eq!(climate.stepped(68.0, true), 69.0);
        climate.step = Some(0.0);
        assert_eq!(climate.stepped(68.0, true), 69.0);
    }

    #[test]
    fn target_text_shows_the_target_or_the_range() {
        let mut climate = climate();
        assert_eq!(climate.target_text(), "21°");
        climate.target = None;
        assert_eq!(climate.target_text(), "-");
        climate.low = Some(19.5);
        climate.high = Some(23.0);
        assert_eq!(climate.target_text(), "19.5-23°");
    }
}
