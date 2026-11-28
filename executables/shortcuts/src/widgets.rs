//! Small helpers over the guest graphics calls.

pub use application_support::widgets::{
    FONT_LARGE, FONT_MEDIUM, FONT_SMALL, OUTLINE, PRIMARY, SYMBOL_NEXT, SYMBOL_PREVIOUS, container,
    delete, flex, label, labelled_button, paragraph, set_hidden, set_text,
};

/// LVGL icon font glyphs for the media controls.
pub const SYMBOL_PLAY_PAUSE: &str = "\u{F04C}";
pub const SYMBOL_STOP: &str = "\u{F04D}";
pub const SYMBOL_VOLUME_DOWN: &str = "\u{F027}";
pub const SYMBOL_VOLUME_UP: &str = "\u{F028}";
pub const SYMBOL_MUTE: &str = "\u{F026}";
