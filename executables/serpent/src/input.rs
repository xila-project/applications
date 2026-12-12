//! Translation of raw input into game commands, independent of the interface.

use crate::game::Direction;

/// First code of a printable key. The graphics interface reports a character
/// key as `KEY_CHARACTER_BASE | byte`.
pub const KEY_CHARACTER_BASE: u32 = 0x100;
// LVGL key codes of the keys that the game uses (`lv_key_t`).
const KEY_UP: u32 = 17;
const KEY_DOWN: u32 = 18;
const KEY_RIGHT: u32 = 19;
const KEY_LEFT: u32 = 20;

/// An action that a key or a control requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Turn(Direction),
    TogglePause,
    Restart,
}

/// Translate a key code of an event record. Arrow keys and the letters W, A, S
/// and D turn the line. P and the space bar toggle the pause. R restarts the
/// game. The Enter key is not a command, because it also clicks the button that
/// has the focus.
pub fn command_from_key(key: u32) -> Option<Command> {
    let character = key
        .checked_sub(KEY_CHARACTER_BASE)
        .and_then(|byte| u8::try_from(byte).ok());
    match (key, character.map(|byte| byte.to_ascii_lowercase())) {
        (KEY_UP, _) | (_, Some(b'w')) => Some(Command::Turn(Direction::Up)),
        (KEY_DOWN, _) | (_, Some(b's')) => Some(Command::Turn(Direction::Down)),
        (KEY_LEFT, _) | (_, Some(b'a')) => Some(Command::Turn(Direction::Left)),
        (KEY_RIGHT, _) | (_, Some(b'd')) => Some(Command::Turn(Direction::Right)),
        (_, Some(b'p' | b' ')) => Some(Command::TogglePause),
        (_, Some(b'r')) => Some(Command::Restart),
        _ => None,
    }
}

/// Recognizes a swipe from the pointer positions of a press.
///
/// The tracker reports a direction as soon as the pointer moved by the
/// threshold since the press or since the last report. The pointer can then
/// draw a second swipe without a release.
#[derive(Clone, Copy, Debug, Default)]
pub struct SwipeTracker {
    origin: Option<(i32, i32)>,
}

impl SwipeTracker {
    pub const fn new() -> Self {
        Self { origin: None }
    }

    /// Start tracking at a press.
    pub fn begin(&mut self, x: i32, y: i32) {
        self.origin = Some((x, y));
    }

    /// Stop tracking at a release.
    pub fn end(&mut self) {
        self.origin = None;
    }

    /// Update the pointer position. Returns the direction of a swipe when the
    /// movement along the main axis reaches `threshold` (at least 1).
    pub fn update(&mut self, x: i32, y: i32, threshold: i32) -> Option<Direction> {
        let Some((origin_x, origin_y)) = self.origin else {
            self.origin = Some((x, y));
            return None;
        };
        let delta_x = x.saturating_sub(origin_x);
        let delta_y = y.saturating_sub(origin_y);
        let (horizontal, vertical) = (delta_x.unsigned_abs(), delta_y.unsigned_abs());
        let threshold = threshold.max(1).unsigned_abs();
        if horizontal.max(vertical) < threshold {
            return None;
        }
        self.origin = Some((x, y));
        Some(if horizontal >= vertical {
            if delta_x > 0 {
                Direction::Right
            } else {
                Direction::Left
            }
        } else if delta_y > 0 {
            Direction::Down
        } else {
            Direction::Up
        })
    }
}
