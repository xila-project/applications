//! Small helpers over the guest graphics calls.

use std::ffi::CString;
use wasm::*;
use zeroize::Zeroizing;

/// shadcn button variants, numbered as `lv_theme_shadcn_variant_t`.
pub const PRIMARY: u32 = 0;
pub const OUTLINE: u32 = 2;
pub const DESTRUCTIVE: u32 = 4;

pub const FONT_SMALL: u32 = 0;
pub const FONT_MEDIUM: u32 = 1;
pub const FONT_LARGE: u32 = 2;

pub const SYMBOL_SETTINGS: &str = "\u{F013}";
pub const SYMBOL_REFRESH: &str = "\u{F021}";
/// LVGL icon font glyphs for the media player controls.
pub const SYMBOL_PREVIOUS: &str = "\u{F048}";
pub const SYMBOL_PLAY: &str = "\u{F04B}";
pub const SYMBOL_PAUSE: &str = "\u{F04C}";
pub const SYMBOL_NEXT: &str = "\u{F051}";
pub const SYMBOL_STOP: &str = "\u{F04D}";
pub const SYMBOL_PLUS: &str = "\u{F067}";
pub const SYMBOL_MINUS: &str = "\u{F068}";
pub const SYMBOL_UP: &str = "\u{F077}";
pub const SYMBOL_DOWN: &str = "\u{F078}";

/// Plain container without the card styling `object_create` gets from the theme.
pub unsafe fn container(parent: ObjectHandle) -> wasm::Result<ObjectHandle> {
    unsafe {
        let object = object_create(parent)?;
        object_set_background(object, 0, 0, 0)?;
        object_set_border(object, 0, 0, 0, 0)?;
        object_set_padding(object, 0)?;
        object_remove_flag(object, ObjectFlag::Scrollable)?;
        Ok(object)
    }
}

/// Full-width container laying its children out in a row or a column.
pub unsafe fn flex(parent: ObjectHandle, flow: FlexFlow) -> wasm::Result<ObjectHandle> {
    unsafe {
        let object = container(parent)?;
        object_set_size(object, percentage(100)?, size_content())?;
        object_set_flex_flow(object, flow)?;
        object_set_flex_align(
            object,
            FlexAlign::Start,
            FlexAlign::Center,
            FlexAlign::Center,
        )?;
        Ok(object)
    }
}

pub unsafe fn label(parent: ObjectHandle, text: &str, font: u32) -> wasm::Result<ObjectHandle> {
    unsafe {
        let label = label_create(parent)?;
        object_set_font(label, font, 0)?;
        set_text(label, text)?;
        Ok(label)
    }
}

/// A label that takes the whole width and wraps.
pub unsafe fn paragraph(parent: ObjectHandle, text: &str, font: u32) -> wasm::Result<ObjectHandle> {
    unsafe {
        let label = label(parent, text, font)?;
        object_set_width(label, percentage(100)?)?;
        Ok(label)
    }
}

/// `text` as a C string. Text from Home Assistant (names, titles, states) can
/// hold a NUL character, which a C string cannot: it is dropped, instead of
/// failing the whole screen.
fn c_string(text: &str) -> wasm::Result<CString> {
    CString::new(text.replace('\0', "")).map_err(|_| -1)
}

pub unsafe fn set_text(label: ObjectHandle, text: &str) -> wasm::Result<()> {
    let text = c_string(text)?;
    unsafe { label_set_text(label, text.as_ptr()) }
}

pub unsafe fn set_hidden(object: ObjectHandle, hidden: bool) -> wasm::Result<()> {
    unsafe {
        if hidden {
            object_add_flag(object, ObjectFlag::Hidden)
        } else {
            object_remove_flag(object, ObjectFlag::Hidden)
        }
    }
}

pub unsafe fn button(parent: ObjectHandle, text: &str, variant: u32) -> wasm::Result<ObjectHandle> {
    unsafe { labelled_button(parent, text, variant).map(|(button, _)| button) }
}

/// A button and its caption label.
pub unsafe fn labelled_button(
    parent: ObjectHandle,
    text: &str,
    variant: u32,
) -> wasm::Result<(ObjectHandle, ObjectHandle)> {
    unsafe {
        let button = button_create(parent)?;
        object_set_theme_variant(button, variant)?;
        let caption = label_create(button)?;
        set_text(caption, text)?;
        object_align(caption, Align::Center, 0, 0)?;
        Ok((button, caption))
    }
}

/// One-line text field with an initial value. The text is set before the
/// maximum length: setting the limit first makes LVGL send one insert event
/// per character, which fills the host event queue.
pub unsafe fn field(parent: ObjectHandle, value: &str, maximum: u32) -> wasm::Result<ObjectHandle> {
    unsafe {
        let area = textarea_create(parent)?;
        textarea_set_one_line(area, true)?;
        object_set_width(area, percentage(100)?)?;
        set_field(area, value)?;
        textarea_set_max_length(area, maximum)?;
        Ok(area)
    }
}

pub unsafe fn set_field(area: ObjectHandle, value: &str) -> wasm::Result<()> {
    let value = c_string(value)?;
    unsafe { textarea_set_text(area, value.as_ptr()) }
}

/// Sets the text of a field that already has its maximum length, without the
/// one insert event per character that a set limit makes LVGL send: the
/// limit is lifted while the text is set, then restored.
pub unsafe fn set_field_bounded(area: ObjectHandle, value: &str, maximum: u32) -> wasm::Result<()> {
    unsafe {
        textarea_set_max_length(area, 0)?;
        set_field(area, value)?;
        textarea_set_max_length(area, maximum)
    }
}

pub unsafe fn field_text(area: ObjectHandle) -> wasm::Result<String> {
    let mut buffer = Vec::new();
    let text = read_graphics_string(&mut buffer, |output, capacity, required| unsafe {
        textarea_get_text(area, output, capacity, required)
    })?;
    Ok(text.to_string_lossy().into_owned())
}

/// The text of a field that holds a secret. The copies in the guest are
/// overwritten when they drop.
pub unsafe fn secret_text(area: ObjectHandle) -> wasm::Result<Zeroizing<String>> {
    let mut buffer = Zeroizing::new(Vec::new());
    let text = read_graphics_string(&mut buffer, |output, capacity, required| unsafe {
        textarea_get_text(area, output, capacity, required)
    })?;
    Ok(Zeroizing::new(text.to_string_lossy().into_owned()))
}

/// Empties a field that holds a secret of `length` bytes. It first sets a text
/// of the same length, so that the old one is overwritten when the allocator of
/// the host gives the same block again.
pub unsafe fn clear_secret(area: ObjectHandle, length: usize, maximum: u32) -> wasm::Result<()> {
    unsafe {
        set_field_bounded(area, &"*".repeat(length), maximum)?;
        set_field_bounded(area, "", maximum)
    }
}

pub unsafe fn is_checked(object: ObjectHandle) -> wasm::Result<bool> {
    unsafe { Ok(object_get_state(object)? & STATE_CHECKED != 0) }
}

pub unsafe fn set_checked(object: ObjectHandle, checked: bool) -> wasm::Result<()> {
    unsafe {
        if checked {
            object_add_state(object, STATE_CHECKED)
        } else {
            object_remove_state(object, STATE_CHECKED)
        }
    }
}

pub unsafe fn delete(object: ObjectHandle) -> wasm::Result<()> {
    unsafe { object_delete(object) }
}
