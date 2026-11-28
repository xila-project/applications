//! Small helpers over the guest graphics calls.

use std::ffi::CString;
use wasm::*;

pub use application_support::widgets::{
    DESTRUCTIVE, FONT_LARGE, FONT_MEDIUM, FONT_SMALL, GHOST, MUTED_COLOR, OUTLINE, PRIMARY,
    SECRET_MASK, SYMBOL_REFRESH, SYMBOL_SETTINGS, ScrollPage, button, container, delete, field,
    field_caption, field_text, flex, is_checked, label, labelled_button, paragraph, scroll_page,
    section_heading, set_checked, set_field_bounded, set_hidden, set_message, set_text,
};

pub const FONT_EXTRA_LARGE: u32 = 3;

pub unsafe fn dropdown(
    parent: *mut Object,
    options: &[&str],
    selected: usize,
) -> wasm::Result<*mut Object> {
    unsafe {
        let dropdown = dropdown_create(parent)?;
        let options = CString::new(options.join("\n")).map_err(|_| -1)?;
        dropdown_set_options(dropdown, options.as_ptr())?;
        dropdown_set_selected(dropdown, selected as u32)?;
        object_set_width(dropdown, percentage(100)?)?;
        Ok(dropdown)
    }
}
