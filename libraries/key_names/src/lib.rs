//! Key names that debugging clients send to inject keyboard input.

#![no_std]

use graphics::input::Key;

/// The key that `name` names: a key name such as `enter`, or one printable
/// ASCII character.
pub fn parse_key(name: &str) -> Option<Key> {
    Some(match name {
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "escape" => Key::Escape,
        "delete" => Key::Delete,
        "backspace" => Key::Backspace,
        "enter" => Key::Enter,
        "next" => Key::Next,
        "previous" => Key::Previous,
        "home" => Key::Home,
        "end" => Key::End,
        name if name.len() == 1 && name.as_bytes()[0].is_ascii_graphic() => {
            Key::Character(name.as_bytes()[0])
        }
        _ => return None,
    })
}
