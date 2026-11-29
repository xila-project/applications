use alloc::ffi::CString;
use device::screen::Point;
use xila::graphics::{
    color::Color,
    fonts::{get_font_extra_large, get_font_large},
    lvgl,
};

use crate::error::{Error, Result};

pub unsafe fn create_icon(
    parent: *mut lvgl::lv_obj_t,
    icon_color: Color,
    icon_string: &str,
    size: Point,
) -> Result<*mut lvgl::lv_obj_t> {
    unsafe {
        // SAFETY: the caller holds the graphics lock and owns the parent.
        let icon = lvgl::lv_obj_create(parent);

        if icon.is_null() {
            return Err(Error::FailedToCreateObject);
        }

        lvgl::lv_obj_remove_flag(
            icon,
            lvgl::lv_obj_flag_t_LV_OBJ_FLAG_CLICKABLE | lvgl::lv_obj_flag_t_LV_OBJ_FLAG_SCROLLABLE,
        );
        lvgl::lv_obj_set_style_pad_all(icon, 0, lvgl::LV_STATE_DEFAULT);
        lvgl::lv_obj_set_style_border_width(icon, 0, lvgl::LV_STATE_DEFAULT);
        lvgl::lv_obj_set_size(icon, size.get_x().into(), size.get_y().into());

        lvgl::lv_obj_set_style_bg_color(icon, icon_color.into_lvgl_color(), lvgl::LV_STATE_DEFAULT);
        lvgl::lv_obj_set_style_text_color(
            icon,
            Color::WHITE.into_lvgl_color(),
            lvgl::LV_STATE_DEFAULT,
        );

        let label = lvgl::lv_label_create(icon);

        if label.is_null() {
            return Err(Error::FailedToCreateObject);
        }

        if size.get_x() >= 48 {
            lvgl::lv_obj_set_style_text_font(label, get_font_extra_large(), lvgl::LV_STATE_DEFAULT);
        } else {
            lvgl::lv_obj_set_style_text_font(label, get_font_large(), lvgl::LV_STATE_DEFAULT);
        }

        let icon_string = CString::new(icon_string).map_err(Error::NullCharacterInString)?;

        lvgl::lv_label_set_text(label, icon_string.as_ptr());
        lvgl::lv_obj_set_align(label, lvgl::lv_align_t_LV_ALIGN_CENTER);

        Ok(icon)
    }
}
