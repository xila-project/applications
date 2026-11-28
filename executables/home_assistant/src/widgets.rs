//! Small helpers over the guest graphics calls.

pub use application_support::widgets::{
    DESTRUCTIVE, FONT_LARGE, FONT_MEDIUM, FONT_SMALL, GHOST, MUTED_COLOR, OUTLINE, PRIMARY,
    SECRET_MASK, SYMBOL_NEXT, SYMBOL_PREVIOUS, SYMBOL_REFRESH, SYMBOL_SETTINGS, ScrollPage, button,
    container, delete, field, field_caption, field_text, flex, is_checked, label, labelled_button,
    paragraph, scroll_page, section_heading, set_checked, set_field_bounded, set_hidden,
    set_message, set_text,
};

/// LVGL icon font glyphs for the media controls.
pub const SYMBOL_PLAY: &str = "\u{F04B}";
pub const SYMBOL_PAUSE: &str = "\u{F04C}";
