//! The widgets that only this application uses, and the shared ones.

pub use guest_interface::widgets::*;
use wasm::*;
use zeroize::Zeroizing;

/// Glyphs of the LVGL icon font.
pub const SYMBOL_PLAY: &str = "\u{F04B}";
pub const SYMBOL_PLUS: &str = "\u{F067}";
pub const SYMBOL_MINUS: &str = "\u{F068}";
pub const SYMBOL_UP: &str = "\u{F077}";
pub const SYMBOL_DOWN: &str = "\u{F078}";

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
