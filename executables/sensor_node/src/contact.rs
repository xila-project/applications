//! The filter against the bounce of a contact.

use std::time::{Duration, Instant};

/// The state of one digital input. A new level counts after each sample had it
/// for the complete delay.
#[derive(Default)]
pub struct Contact {
    state: Option<bool>,
    /// The time of the first sample with the other level.
    changed: Option<Instant>,
}

impl Contact {
    /// Takes a sample. Returns the filtered level. The first sample counts at
    /// once.
    pub fn sample(&mut self, level: bool, now: Instant, delay: Duration) -> bool {
        let state = *self.state.get_or_insert(level);
        if level == state {
            self.changed = None;
            return state;
        }
        let changed = *self.changed.get_or_insert(now);
        if now.duration_since(changed) < delay {
            return state;
        }
        *self = Self {
            state: Some(level),
            changed: None,
        };
        level
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_counts_after_the_delay_without_a_bounce() {
        let start = Instant::now();
        let run = |delay, samples: &[(u64, bool)]| {
            let mut contact = Contact::default();
            samples
                .iter()
                .map(|&(time, level)| {
                    let now = start + Duration::from_millis(time);
                    contact.sample(level, now, Duration::from_millis(delay))
                })
                .collect::<Vec<_>>()
        };
        let bounce = [
            (0, true),
            (50, false),
            // The bounce starts the delay again.
            (100, true),
            (150, false),
            (200, false),
            (250, false),
        ];
        assert_eq!(run(100, &bounce), [true, true, true, true, true, false]);
        assert_eq!(run(0, &bounce), [true, false, true, false, false, false]);
    }
}
