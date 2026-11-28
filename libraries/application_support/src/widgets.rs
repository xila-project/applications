//! Small helpers over the guest graphics calls.

use std::ffi::{CStr, CString};
use wasm::*;

/// shadcn button variants, numbered as `lv_theme_shadcn_variant_t`.
pub const PRIMARY: u32 = 0;
pub const OUTLINE: u32 = 2;
pub const GHOST: u32 = 3;
pub const DESTRUCTIVE: u32 = 4;

pub const FONT_SMALL: u32 = 0;
pub const FONT_MEDIUM: u32 = 1;
pub const FONT_LARGE: u32 = 2;
pub const SYMBOL_SETTINGS: &str = "\u{F013}";
pub const SYMBOL_REFRESH: &str = "\u{F021}";
/// LVGL icon font glyphs for the media controls.
pub const SYMBOL_PREVIOUS: &str = "\u{F048}";
pub const SYMBOL_NEXT: &str = "\u{F051}";

pub const MUTED_COLOR: u32 = 0x71717A;

/// Plain container without the card styling `object_create` gets from the theme.
///
/// # Safety
/// `parent` must be a valid guest handle to a live parent object.
pub unsafe fn container(parent: *mut Object) -> wasm::Result<*mut Object> {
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
///
/// # Safety
/// `parent` must be a valid guest handle to a live parent object.
pub unsafe fn flex(parent: *mut Object, flow: FlexFlow) -> wasm::Result<*mut Object> {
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

/// # Safety
/// `parent` must be a valid guest handle to a live parent object.
pub unsafe fn label(parent: *mut Object, text: &str, font: u32) -> wasm::Result<*mut Object> {
    unsafe {
        let label = label_create(parent)?;
        object_set_font(label, font, 0)?;
        set_text(label, text)?;
        Ok(label)
    }
}

/// A label that takes the whole width and wraps.
///
/// # Safety
/// `parent` must be a valid guest handle to a live parent object.
pub unsafe fn paragraph(parent: *mut Object, text: &str, font: u32) -> wasm::Result<*mut Object> {
    unsafe {
        let label = label(parent, text, font)?;
        object_set_width(label, percentage(100)?)?;
        Ok(label)
    }
}

// Drop NUL characters before passing text to the graphics API.
fn c_string(text: &str) -> wasm::Result<CString> {
    CString::new(text.replace('\0', "")).map_err(|_| -1)
}

/// # Safety
/// `label` must be a valid guest handle to a live label.
pub unsafe fn set_text(label: *mut Object, text: &str) -> wasm::Result<()> {
    let text = c_string(text)?;
    unsafe { label_set_text(label, text.as_ptr()) }
}

/// # Safety
/// `object` must be a valid guest handle to a live graphics object.
pub unsafe fn set_hidden(object: *mut Object, hidden: bool) -> wasm::Result<()> {
    unsafe {
        if hidden {
            object_add_flag(object, ObjectFlag::Hidden)
        } else {
            object_remove_flag(object, ObjectFlag::Hidden)
        }
    }
}

/// # Safety
/// `parent` must be a valid guest handle to a live parent object.
pub unsafe fn button(parent: *mut Object, text: &str, variant: u32) -> wasm::Result<*mut Object> {
    unsafe { labelled_button(parent, text, variant).map(|(button, _)| button) }
}

/// A button and its caption label.
///
/// # Safety
/// `parent` must be a valid guest handle to a live parent object.
pub unsafe fn labelled_button(
    parent: *mut Object,
    text: &str,
    variant: u32,
) -> wasm::Result<(*mut Object, *mut Object)> {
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
///
/// # Safety
/// `parent` must be a valid guest handle to a live parent object.
pub unsafe fn field(parent: *mut Object, value: &str, maximum: u32) -> wasm::Result<*mut Object> {
    unsafe {
        let area = textarea_create(parent)?;
        textarea_set_one_line(area, true)?;
        object_set_width(area, percentage(100)?)?;
        set_field(area, value)?;
        textarea_set_max_length(area, maximum)?;
        Ok(area)
    }
}

unsafe fn set_field(area: *mut Object, value: &str) -> wasm::Result<()> {
    let value = c_string(value)?;
    unsafe { textarea_set_text(area, value.as_ptr()) }
}

/// What a hidden secret field shows instead of the secret. The length is
/// fixed: it must not leak how long the secret is.
pub const SECRET_MASK: &str = "********";

/// Sets the text of a field that already has its maximum length, without the
/// one insert event per character that a set limit makes LVGL send: the
/// limit is lifted while the text is set, then restored.
///
/// # Safety
/// `area` must be a valid guest handle to a live text area.
pub unsafe fn set_field_bounded(area: *mut Object, value: &str, maximum: u32) -> wasm::Result<()> {
    unsafe {
        textarea_set_max_length(area, 0)?;
        set_field(area, value)?;
        textarea_set_max_length(area, maximum)
    }
}

/// # Safety
/// `area` must be a valid guest handle to a live text area.
pub unsafe fn field_text(area: *mut Object) -> wasm::Result<String> {
    unsafe {
        let length = textarea_get_text_length(area)?.max(0) as usize;
        let mut buffer = vec![0i8; length + 1];
        textarea_get_text(area, buffer.as_mut_ptr(), buffer.len())?;
        Ok(CStr::from_ptr(buffer.as_ptr())
            .to_string_lossy()
            .into_owned())
    }
}

/// # Safety
/// `object` must be a valid guest handle to a live graphics object.
pub unsafe fn is_checked(object: *mut Object) -> wasm::Result<bool> {
    unsafe { Ok(object_get_state(object)? & STATE_CHECKED != 0) }
}

/// # Safety
/// `object` must be a valid guest handle to a live graphics object.
pub unsafe fn set_checked(object: *mut Object, checked: bool) -> wasm::Result<()> {
    unsafe {
        if checked {
            object_add_state(object, STATE_CHECKED)
        } else {
            object_remove_state(object, STATE_CHECKED)
        }
    }
}

/// # Safety
/// `object` must be a valid guest handle to a live graphics object.
pub unsafe fn delete(object: *mut Object) -> wasm::Result<()> {
    unsafe { object_delete(u32::try_from(object as usize).map_err(|_| -1)?) }
}

/// Caption above a field.
///
/// # Safety
/// `parent` must be a valid guest handle to a live parent object.
pub unsafe fn field_caption(parent: *mut Object, text: &str) -> wasm::Result<*mut Object> {
    unsafe {
        let caption = paragraph(parent, text, FONT_SMALL)?;
        object_set_text_color(caption, MUTED_COLOR, 0)?;
        Ok(caption)
    }
}

/// Full-width heading above a group of fields.
///
/// # Safety
/// `parent` must be a valid guest handle to a live parent object.
pub unsafe fn section_heading(parent: *mut Object, text: &str) -> wasm::Result<*mut Object> {
    unsafe { paragraph(parent, text, FONT_MEDIUM) }
}

/// A page filling the window: a bar, a message line, then a scrolling body.
pub struct ScrollPage {
    pub root: *mut Object,
    pub bar: *mut Object,
    pub message: *mut Object,
    pub body: *mut Object,
}

/// Creates an empty page with a title, message label and scrolling body.
///
/// # Safety
/// `window` must be a valid guest handle to a live window object.
pub unsafe fn scroll_page(window: *mut Object, title: &str) -> wasm::Result<ScrollPage> {
    unsafe {
        let root = container(window)?;
        object_set_width(root, percentage(100)?)?;
        object_set_flex_grow(root, 1)?;
        object_set_flex_flow(root, FlexFlow::Column)?;
        let bar = flex(root, FlexFlow::Row)?;
        let heading = label(bar, title, FONT_LARGE)?;
        object_set_width(heading, 0)?;
        object_set_flex_grow(heading, 1)?;
        let message = paragraph(root, "", FONT_SMALL)?;
        set_hidden(message, true)?;
        let body = container(root)?;
        object_set_width(body, percentage(100)?)?;
        object_set_flex_grow(body, 1)?;
        object_set_flex_flow(body, FlexFlow::Column)?;
        object_set_flex_align(body, FlexAlign::Start, FlexAlign::Start, FlexAlign::Start)?;
        object_set_padding(body, 4)?;
        object_add_flag(body, ObjectFlag::Scrollable)?;
        Ok(ScrollPage {
            root,
            bar,
            message,
            body,
        })
    }
}

/// Updates a message label and hides it when the text is empty.
///
/// # Safety
/// `message` must be a valid guest handle to a live label.
pub unsafe fn set_message(message: *mut Object, text: &str, color: u32) -> wasm::Result<()> {
    unsafe {
        set_text(message, text)?;
        object_set_text_color(message, color, 0)?;
        set_hidden(message, text.is_empty())
    }
}
