//! Logic of Hardware Lab that does not touch a device: the choices that a line
//! offers from its reported capabilities, the order of the line names, the
//! meaning of device error codes and the blink schedule.
#![no_std]

use core::cmp::Ordering;

/// What a line reports with the `GET_CAPABILITIES` control command.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capabilities {
    pub input: bool,
    pub output: bool,
    pub pull_up: bool,
    pub pull_down: bool,
    pub open_drain: bool,
}

/// Direction of a configured line. An output also sets its first level, so
/// that one choice gives the complete request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Input,
    OutputLow,
    OutputHigh,
}

impl Mode {
    pub const fn is_output(self) -> bool {
        !matches!(self, Self::Input)
    }
}

/// Pull resistor. The discriminant is the `pull` code of `ConfigureAbi`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pull {
    None = 0,
    Up = 1,
    Down = 2,
}

/// Output stage. The discriminant is the `drive_mode` code of `ConfigureAbi`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drive {
    PushPull = 0,
    OpenDrain = 1,
}

/// The choices of one drop-down list, in display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choices<T: Copy> {
    items: [Option<T>; 3],
}

impl<T: Copy> Choices<T> {
    fn new(items: [Option<T>; 3]) -> Self {
        Self { items }
    }

    pub fn iter(&self) -> impl Iterator<Item = T> + '_ {
        self.items.iter().flatten().copied()
    }

    /// The choice at `index` of the drop-down list.
    pub fn get(&self, index: usize) -> Option<T> {
        self.iter().nth(index)
    }

    pub fn is_empty(&self) -> bool {
        self.iter().next().is_none()
    }
}

impl<T: Copy + PartialEq> Choices<T> {
    /// The index of `choice` in the drop-down list.
    pub fn position(&self, choice: T) -> Option<usize> {
        self.iter().position(|item| item == choice)
    }
}

impl Capabilities {
    pub fn modes(self) -> Choices<Mode> {
        Choices::new([
            self.input.then_some(Mode::Input),
            self.output.then_some(Mode::OutputLow),
            self.output.then_some(Mode::OutputHigh),
        ])
    }

    pub fn pulls(self) -> Choices<Pull> {
        Choices::new([
            Some(Pull::None),
            self.pull_up.then_some(Pull::Up),
            self.pull_down.then_some(Pull::Down),
        ])
    }

    /// Output stages. Push-pull is always offered for an output line.
    pub fn drives(self) -> Choices<Drive> {
        Choices::new([
            self.output.then_some(Drive::PushPull),
            (self.output && self.open_drain).then_some(Drive::OpenDrain),
            None,
        ])
    }
}

/// Orders device names such as `pin2` and `pin10` by their number, so that the
/// list follows the board and not the character order.
pub fn compare_names(first: &str, second: &str) -> Ordering {
    let (first_prefix, first_number) = split_number(first);
    let (second_prefix, second_number) = split_number(second);
    first_prefix
        .cmp(second_prefix)
        .then(first_number.cmp(&second_number))
        .then(first.cmp(second))
}

/// Splits a name into its text and its final decimal number, if any.
fn split_number(name: &str) -> (&str, Option<u64>) {
    let prefix = name.trim_end_matches(|character: char| character.is_ascii_digit());
    (prefix, name[prefix.len()..].parse().ok())
}

/// Meaning of a failed operation on a line, from its WASI error number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Another descriptor holds the line (`EBUSY`).
    Busy,
    /// The device permissions refuse the access (`EACCES`, `EPERM`).
    Permission,
    /// The controller refused the request: an unsupported option or a line
    /// that the board keeps (`EIO`, `ENOTSUP`, `EINVAL`).
    Refused,
    /// The line is not configured (`ENODEV`).
    Unconfigured,
    /// The device node does not exist any more (`ENOENT`).
    Missing,
    Other,
}

impl Failure {
    pub const fn from_error_number(error_number: i32) -> Self {
        match error_number {
            10 => Self::Busy,
            2 | 63 => Self::Permission,
            28 | 29 | 58 => Self::Refused,
            43 => Self::Unconfigured,
            44 => Self::Missing,
            _ => Self::Other,
        }
    }
}

/// Fixed-rate schedule of the blink tool. It counts in milliseconds from any
/// monotonic origin. A late turn changes the level once: missed changes are
/// not queued.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Blink {
    next: u64,
}

impl Blink {
    /// Time between two level changes.
    pub const HALF_PERIOD: u64 = 500;

    pub const fn start(now: u64) -> Self {
        Self {
            next: now + Self::HALF_PERIOD,
        }
    }

    /// Returns whether the level must change now, and plans the next change
    /// one half period after the planned one, so that the rate does not drift.
    /// After a turn that is more than a half period late, the schedule starts
    /// again from `now`.
    pub fn is_due(&mut self, now: u64) -> bool {
        if now < self.next {
            return false;
        }
        self.next += Self::HALF_PERIOD;
        if self.next <= now {
            self.next = now + Self::HALF_PERIOD;
        }
        true
    }

    /// Milliseconds until the next change.
    pub fn remaining(&self, now: u64) -> u64 {
        self.next.saturating_sub(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Capabilities = Capabilities {
        input: true,
        output: true,
        pull_up: true,
        pull_down: true,
        open_drain: true,
    };

    #[test]
    fn full_line_offers_every_choice() {
        assert_eq!(ALL.modes().get(2), Some(Mode::OutputHigh));
        assert_eq!(ALL.pulls().get(2), Some(Pull::Down));
        assert_eq!(ALL.drives().get(1), Some(Drive::OpenDrain));
    }

    #[test]
    fn position_is_the_index_in_the_drop_down_list() {
        assert_eq!(ALL.modes().position(Mode::OutputHigh), Some(2));
        let line = Capabilities {
            pull_up: false,
            ..ALL
        };
        assert_eq!(line.pulls().position(Pull::Down), Some(1));
        assert_eq!(line.pulls().position(Pull::Up), None);
    }

    #[test]
    fn input_only_line_offers_no_output_choice() {
        let input_only = Capabilities {
            input: true,
            ..Capabilities::default()
        };
        assert_eq!(input_only.modes().iter().count(), 1);
        assert_eq!(input_only.pulls().get(0), Some(Pull::None));
        assert_eq!(input_only.pulls().get(1), None);
        assert!(input_only.drives().is_empty());
    }

    #[test]
    fn missing_pull_up_moves_pull_down_to_the_second_entry() {
        let line = Capabilities {
            pull_up: false,
            ..ALL
        };
        assert_eq!(line.pulls().get(1), Some(Pull::Down));
        assert_eq!(line.pulls().get(2), None);
    }

    #[test]
    fn names_follow_their_numbers() {
        assert_eq!(compare_names("pin2", "pin10"), Ordering::Less);
        assert_eq!(compare_names("pin10", "pin10"), Ordering::Equal);
        assert_eq!(compare_names("led", "pin1"), Ordering::Less);
        assert_eq!(compare_names("pin", "pin0"), Ordering::Less);
    }

    #[test]
    fn error_numbers_map_to_failures() {
        assert_eq!(Failure::from_error_number(10), Failure::Busy);
        assert_eq!(Failure::from_error_number(2), Failure::Permission);
        assert_eq!(Failure::from_error_number(29), Failure::Refused);
        assert_eq!(Failure::from_error_number(43), Failure::Unconfigured);
        assert_eq!(Failure::from_error_number(44), Failure::Missing);
        assert_eq!(Failure::from_error_number(1), Failure::Other);
    }

    #[test]
    fn blink_keeps_its_rate_when_a_turn_is_a_little_late() {
        let mut blink = Blink::start(1_000);
        assert!(!blink.is_due(1_499));
        assert_eq!(blink.remaining(1_400), 100);
        // A turn 20 ms late does not move the next change.
        assert!(blink.is_due(1_520));
        assert_eq!(blink.remaining(1_520), 480);
        assert!(!blink.is_due(1_999));
        assert!(blink.is_due(2_000));
    }

    #[test]
    fn blink_changes_once_after_a_late_turn_without_catching_up() {
        let mut blink = Blink::start(1_000);
        assert!(blink.is_due(1_500));
        // A turn that comes more than three periods late changes the level once.
        assert!(blink.is_due(3_700));
        assert!(!blink.is_due(4_199));
        assert!(blink.is_due(4_200));
        assert_eq!(blink.remaining(4_200), 500);
    }
}
