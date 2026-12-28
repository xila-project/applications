//! The widgets that only this application uses, and the shared ones.

pub use guest_interface::widgets::*;
use std::ffi::CString;
use wasm::*;

pub const FONT_EXTRA_LARGE: u32 = 3;

/// Value of `object_set_surface` for the muted surface.
const SURFACE_MUTED: u32 = 3;

/// Gives `label` the secondary text color of the theme, which follows the
/// light and the dark mode. A guest has no text role call: the muted surface
/// gives the color, and its fill is removed.
pub unsafe fn mute(label: ObjectHandle) -> wasm::Result<()> {
    unsafe {
        object_set_surface(label, SURFACE_MUTED)?;
        object_set_background(label, 0, 0, 0)
    }
}

/// A line of text that is secondary or colored. It has one label for each:
/// a guest cannot remove a color that it set, to get the theme color back.
#[derive(Clone, Copy)]
pub struct Message {
    muted: ObjectHandle,
    colored: ObjectHandle,
}

impl Message {
    /// Takes two empty labels at the same place.
    pub unsafe fn new(muted: ObjectHandle, colored: ObjectHandle) -> wasm::Result<Self> {
        unsafe {
            mute(muted)?;
            set_hidden(muted, true)?;
            set_hidden(colored, true)?;
        }
        Ok(Self { muted, colored })
    }

    /// Shows `text` in `color`, or as secondary text. Empty text hides the line.
    pub unsafe fn show(&self, text: &str, color: Option<u32>) -> wasm::Result<()> {
        unsafe {
            let (shown, other) = match color {
                Some(color) => {
                    object_set_text_color(self.colored, color, 0)?;
                    (self.colored, self.muted)
                }
                None => (self.muted, self.colored),
            };
            set_text(shown, text)?;
            set_hidden(shown, text.is_empty())?;
            set_hidden(other, true)
        }
    }
}

pub unsafe fn dropdown(
    parent: ObjectHandle,
    options: &[&str],
    selected: usize,
) -> wasm::Result<ObjectHandle> {
    unsafe {
        let dropdown = dropdown_create(parent)?;
        let options = CString::new(options.join("\n")).map_err(|_| -1)?;
        dropdown_set_options(dropdown, options.as_ptr())?;
        dropdown_set_selected(dropdown, selected as u32)?;
        object_set_width(dropdown, percentage(100)?)?;
        Ok(dropdown)
    }
}
