use alloc::ffi::CString;
use xila::graphics::{
    color::Color,
    fonts::{get_font_extra_large, get_font_large, get_font_medium},
    lvgl,
};

use crate::error::{Error, Result};

pub(crate) unsafe fn create_icon(
    parent: *mut lvgl::lv_obj_t,
    color: Color,
    text: &str,
    size: i32,
) -> Result<()> {
    let text = CString::new(text).map_err(Error::NullCharacterInString)?;
    // The largest font whose line fills at most five eighths of the icon, so
    // that two wide letters fit. A small icon uses the medium font.
    let font = [get_font_extra_large(), get_font_large()]
        .into_iter()
        .find(|font| font.line_height * 8 <= size * 5)
        .unwrap_or_else(get_font_medium);
    // SAFETY: the caller holds the graphics lock and keeps the parent live.
    unsafe {
        let label = lvgl::lv_label_create(parent);
        if label.is_null() {
            return Err(Error::FailedToCreateObject);
        }
        let style = lvgl::LV_STATE_DEFAULT;
        lvgl::lv_obj_set_size(label, size, size);
        lvgl::lv_obj_set_style_bg_color(label, color.into_lvgl_color(), style);
        lvgl::lv_obj_set_style_bg_opa(label, 255, style);
        lvgl::lv_obj_set_style_radius(label, size / 4, style);
        lvgl::lv_obj_set_style_text_color(label, Color::WHITE.into_lvgl_color(), style);
        lvgl::lv_obj_set_style_text_font(label, font, style);
        lvgl::lv_obj_set_style_text_align(label, lvgl::lv_text_align_t_LV_TEXT_ALIGN_CENTER, style);
        lvgl::lv_obj_set_style_pad_top(label, ((size - font.line_height) / 2).max(0), style);
        lvgl::lv_label_set_long_mode(label, lvgl::lv_label_long_mode_t_LV_LABEL_LONG_MODE_CLIP);
        lvgl::lv_label_set_text(label, text.as_ptr());
    }
    Ok(())
}
