use alloc::{ffi::CString, string::String, vec::Vec};
use core::{ffi::c_void, ptr::NonNull};

use xila::graphics::{color::Color, fonts, input::Key, lvgl, symbol, theme};
use xila::internationalization::t;

use crate::{
    desk::ShortcutEntry,
    error::{Error, Result},
    home::{Action, Metrics},
    icon::create_icon,
};

type Object = *mut lvgl::lv_obj_t;
const DEFAULT: lvgl::lv_style_selector_t = lvgl::LV_STATE_DEFAULT;
const SCROLL: lvgl::lv_obj_flag_t = lvgl::lv_obj_flag_t_LV_OBJ_FLAG_SCROLLABLE;
const BUBBLE: lvgl::lv_obj_flag_t = lvgl::lv_obj_flag_t_LV_OBJ_FLAG_EVENT_BUBBLE;
const CLICK: lvgl::lv_obj_flag_t = lvgl::lv_obj_flag_t_LV_OBJ_FLAG_CLICKABLE;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Grid {
    width: i32,
    height: i32,
    pub(crate) columns: usize,
    rows: usize,
    icon: i32,
    dots: i32,
}

impl Grid {
    pub(crate) unsafe fn for_desk(root: Object) -> Self {
        // SAFETY: the lock is held and the caller has laid out the live root.
        unsafe {
            let width = lvgl::lv_obj_get_width(root).max(1);
            let height = lvgl::lv_obj_get_height(root).max(1);
            let dots = Metrics::pixels(12);
            let area = (height - Metrics::edge_space() - dots).max(1);
            let gap = Metrics::pixels(4);
            let line = fonts::get_font_small().line_height;
            let (cell_width, cell_height) = if width < Metrics::pixels(240) {
                (56, 44)
            } else {
                (78, 68)
            };
            let columns = (width / Metrics::pixels(cell_width)).max(1) as usize;
            let rows = (area / Metrics::pixels(cell_height)).max(1) as usize;
            let icon = Metrics::pixels(44)
                .min(width / columns as i32 - 2 * gap)
                .min(area / rows as i32 - line - 2 * gap)
                .max(1);
            Self {
                width,
                height: area,
                columns,
                rows,
                icon,
                dots,
            }
        }
    }
}

pub(crate) struct Views {
    pub(crate) root: Object,
    pub(crate) cards: Object,
    pub(crate) keyboard: *mut lvgl::lv_group_t,
    pub(crate) pages: Object,
    dots: Object,
}

impl Views {
    pub(crate) unsafe fn new(parent: Object) -> Result<Self> {
        // SAFETY: the lock is held and the caller keeps the parent alive.
        unsafe {
            let root = checked(lvgl::lv_obj_create(parent))?;
            let result = Self::populate(root);
            if result.is_err() {
                lvgl::lv_obj_delete(root);
            }
            result
        }
    }

    unsafe fn populate(root: Object) -> Result<Self> {
        // SAFETY: root is a new child of the shell layout under the lock.
        unsafe {
            flatten(root);
            theme::set_surface(root, theme::Surface::Background);
            lvgl::lv_obj_set_style_bg_opa(root, 255, DEFAULT);
            lvgl::lv_obj_set_size(root, lvgl::lv_pct(100), lvgl::lv_pct(100));

            let pages = carousel(root, lvgl::lv_scroll_snap_t_LV_SCROLL_SNAP_START)?;
            let cards = carousel(root, lvgl::lv_scroll_snap_t_LV_SCROLL_SNAP_CENTER)?;
            lvgl::lv_obj_set_height(cards, lvgl::lv_pct(100));
            lvgl::lv_obj_set_style_pad_bottom(cards, Metrics::edge_space(), DEFAULT);
            lvgl::lv_obj_set_flex_flow(cards, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_ROW);
            lvgl::lv_obj_set_flex_align(
                cards,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_START,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
            );
            lvgl::lv_obj_set_style_pad_column(cards, Metrics::pixels(10), DEFAULT);
            show(cards, false);

            let dots = checked(lvgl::lv_obj_create(root))?;
            flatten(dots);
            lvgl::lv_obj_remove_flag(dots, CLICK);
            lvgl::lv_obj_set_width(dots, lvgl::lv_pct(100));
            lvgl::lv_obj_align(
                dots,
                lvgl::lv_align_t_LV_ALIGN_BOTTOM_MID,
                0,
                -Metrics::edge_space(),
            );
            lvgl::lv_obj_add_event_cb(
                dots,
                Some(draw_dots),
                lvgl::lv_event_code_t_LV_EVENT_DRAW_MAIN,
                pages.cast(),
            );
            lvgl::lv_obj_add_event_cb(
                pages,
                Some(update_dots),
                lvgl::lv_event_code_t_LV_EVENT_SCROLL,
                dots.cast(),
            );
            let keyboard = checked(lvgl::lv_group_create())?;
            Ok(Self {
                root,
                cards,
                keyboard,
                pages,
                dots,
            })
        }
    }

    pub(crate) unsafe fn delete(&self) {
        // SAFETY: the lock excludes callbacks and self owns both objects.
        unsafe {
            lvgl::lv_obj_remove_event_cb_with_user_data(
                self.pages,
                Some(update_dots),
                self.dots.cast(),
            );
            lvgl::lv_group_delete(self.keyboard);
            lvgl::lv_obj_delete(self.root);
        }
    }

    pub(crate) unsafe fn show_overview(&self, overview: bool) {
        // SAFETY: the lock covers these live child objects.
        unsafe {
            show(self.pages, !overview);
            show(self.dots, !overview);
            show(self.cards, overview);
        }
    }

    pub(crate) unsafe fn clear_pages(&self) {
        // SAFETY: Desk owns the carousel. LVGL removes its old group members.
        unsafe {
            if lvgl::lv_obj_get_child_count(self.pages) != 0 {
                lvgl::lv_obj_clean(self.pages);
            }
        }
    }

    pub(crate) unsafe fn clear_cards(&self) {
        // SAFETY: Desk owns the carousel. LVGL removes its old group members.
        unsafe {
            if lvgl::lv_obj_get_child_count(self.cards) != 0 {
                lvgl::lv_obj_clean(self.cards);
            }
        }
    }

    pub(crate) unsafe fn build_pages(
        &self,
        grid: Grid,
        entries: Vec<ShortcutEntry>,
        paths: &mut Vec<String>,
    ) -> Result<()> {
        // SAFETY: the graphics lock is held and all widgets belong to Desk.
        unsafe {
            lvgl::lv_obj_set_height(self.pages, grid.height);
            lvgl::lv_obj_set_height(self.dots, grid.dots);
            let per_page = grid.rows * grid.columns;
            let mut page = self.pages;
            for shortcut in entries {
                let index = paths.len();
                if index.is_multiple_of(per_page) {
                    page = checked(lvgl::lv_obj_create(self.pages))?;
                    flatten(page);
                    lvgl::lv_obj_add_flag(page, BUBBLE);
                    lvgl::lv_obj_set_size(page, grid.width, grid.height);
                    lvgl::lv_obj_set_x(page, (index / per_page) as i32 * grid.width);
                }
                let button = self.button(page, index)?;
                let position = index % per_page;
                let width = grid.width / grid.columns as i32;
                let height = grid.height / grid.rows as i32;
                lvgl::lv_obj_set_size(button, width, height);
                lvgl::lv_obj_set_pos(
                    button,
                    (position % grid.columns) as i32 * width,
                    (position / grid.columns) as i32 * height,
                );
                lvgl::lv_theme_shadcn_set_variant(
                    button,
                    lvgl::lv_theme_shadcn_variant_t_LV_THEME_SHADCN_VARIANT_GHOST,
                );
                lvgl::lv_obj_set_style_pad_row(button, Metrics::pixels(3), DEFAULT);
                create_icon(button, shortcut.color, &shortcut.icon, grid.icon)?;
                label(button, &shortcut.name)?;
                paths.push(shortcut.path);
            }
            lvgl::lv_obj_scroll_to_x(self.pages, 0, false);
            lvgl::lv_obj_invalidate(self.dots);
        }
        Ok(())
    }

    pub(crate) unsafe fn add_desk_card(&self) -> Result<()> {
        // SAFETY: widgets are live under the graphics lock.
        unsafe {
            let width = lvgl::lv_obj_get_width(self.root);
            let card_width = Metrics::pixels(134).min(width * 3 / 4).max(1);
            lvgl::lv_obj_set_style_pad_hor(self.cards, (width - card_width).max(0) / 2, DEFAULT);
            let card = self.card(0, card_width)?;
            label(card, symbol::HOME.to_str().unwrap_or_default())?;
            label(card, t!("overview.desk"))?;
        }
        Ok(())
    }

    pub(crate) unsafe fn add_card(
        &self,
        identifier: usize,
        icon: &str,
        color: Color,
        name: &str,
        title: &str,
    ) -> Result<()> {
        // SAFETY: widgets are live under the graphics lock.
        unsafe {
            let width = lvgl::lv_obj_get_width(self.root);
            let card = self.card(identifier, Metrics::pixels(134).min(width * 3 / 4).max(1))?;
            let height = lvgl::lv_obj_get_height(self.root);
            let size = Metrics::pixels(42)
                .min((height - Metrics::edge_space()) / 3)
                .max(1);
            create_icon(card, color, icon, size)?;
            label(card, name)?;
            if !title.is_empty() && title != name {
                label(card, title)?;
            }
        }
        Ok(())
    }

    unsafe fn card(&self, identifier: usize, width: i32) -> Result<Object> {
        // SAFETY: the overview owns this new button under the graphics lock.
        unsafe {
            let card = self.button(self.cards, identifier)?;
            let available =
                (lvgl::lv_obj_get_height(self.root) - Metrics::edge_space() - Metrics::pixels(12))
                    .max(1);
            let height = (available / 2).max(Metrics::pixels(162)).min(available);
            lvgl::lv_obj_set_size(card, width, height);
            lvgl::lv_obj_set_style_pad_all(card, Metrics::pixels(6), DEFAULT);
            lvgl::lv_obj_set_style_pad_row(card, Metrics::pixels(4), DEFAULT);
            theme::set_surface(card, theme::Surface::Muted);
            Ok(card)
        }
    }

    unsafe fn button(&self, parent: Object, identifier: usize) -> Result<Object> {
        // SAFETY: the lock is held. The new button belongs to parent.
        unsafe {
            let button = checked(lvgl::lv_button_create(parent))?;
            lvgl::lv_obj_set_user_data(button, identifier as *mut c_void);
            lvgl::lv_obj_add_flag(
                button,
                BUBBLE | lvgl::lv_obj_flag_t_LV_OBJ_FLAG_SCROLL_ON_FOCUS,
            );
            lvgl::lv_obj_remove_flag(button, SCROLL);
            lvgl::lv_obj_set_style_pad_all(button, Metrics::pixels(3), DEFAULT);
            lvgl::lv_obj_set_flex_flow(button, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_COLUMN);
            lvgl::lv_obj_set_flex_align(
                button,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
            );
            lvgl::lv_group_add_obj(self.keyboard, button);
            Ok(button)
        }
    }

    pub(crate) unsafe fn focused_index(&self) -> usize {
        // SAFETY: the group and its members are live under the lock.
        unsafe { identifier(lvgl::lv_group_get_focused(self.keyboard)) }
    }

    pub(crate) unsafe fn focused_action(&self, overview: bool) -> Option<Action> {
        // SAFETY: the group stays live under the graphics lock.
        unsafe {
            let button = lvgl::lv_group_get_focused(self.keyboard);
            (!button.is_null()).then(|| button_action(identifier(button), overview))
        }
    }

    pub(crate) unsafe fn focus_overview(&self, identifier: usize) {
        // SAFETY: the lock covers the carousel and its child buttons.
        unsafe {
            let card = (0..lvgl::lv_obj_get_child_count(self.cards) as i32)
                .map(|index| lvgl::lv_obj_get_child(self.cards, index))
                .find(|&card| self::identifier(card) == identifier)
                .unwrap_or_else(|| lvgl::lv_obj_get_child(self.cards, 0));
            if !card.is_null() {
                lvgl::lv_group_focus_obj(card);
                lvgl::lv_obj_update_layout(self.cards);
                self.center_card(card, false);
            }
        }
    }

    unsafe fn center_card(&self, card: Object, animate: bool) {
        // SAFETY: the card and its carousel stay live under the graphics lock.
        unsafe {
            let mut card_area = lvgl::lv_area_t::default();
            let mut carousel_area = lvgl::lv_area_t::default();
            lvgl::lv_obj_get_coords(card, &mut card_area);
            lvgl::lv_obj_get_coords(self.cards, &mut carousel_area);
            let distance = (card_area.x1 + card_area.x2 - carousel_area.x1 - carousel_area.x2) / 2;
            lvgl::lv_obj_scroll_to_x(
                self.cards,
                lvgl::lv_obj_get_scroll_x(self.cards) + distance,
                animate,
            );
        }
    }

    pub(crate) unsafe fn move_focus(&self, key: Key, columns: usize, overview: bool) {
        // SAFETY: the lock covers the group. All members belong to the view.
        unsafe {
            let count = lvgl::lv_group_get_obj_count(self.keyboard) as i32;
            if count == 0 {
                return;
            }
            let focused = lvgl::lv_group_get_focused(self.keyboard);
            let index = (0..count)
                .find(|&index| {
                    lvgl::lv_group_get_obj_by_index(self.keyboard, index as u32) == focused
                })
                .unwrap_or(0);
            let step = match key {
                Key::Left => -1,
                Key::Right => 1,
                Key::Up if !overview => -(columns as i32),
                Key::Down if !overview => columns as i32,
                _ => return,
            };
            let button = lvgl::lv_group_get_obj_by_index(
                self.keyboard,
                (index + step).rem_euclid(count) as u32,
            );
            lvgl::lv_group_focus_obj(button);
            if overview {
                self.center_card(button, true);
            } else {
                lvgl::lv_obj_scroll_to_view(lvgl::lv_obj_get_parent(button), true);
            }
        }
    }
}

pub(crate) fn button_action(identifier: usize, overview: bool) -> Action {
    match (overview, identifier) {
        (true, 0) => Action::Desk,
        (true, _) => Action::Open(identifier),
        (false, _) => Action::Launch(identifier),
    }
}

pub(crate) unsafe fn identifier(button: Object) -> usize {
    // SAFETY: the caller holds the lock and passes a null or live pointer.
    unsafe {
        if button.is_null() {
            0
        } else {
            lvgl::lv_obj_get_user_data(button) as usize
        }
    }
}

fn checked<T>(pointer: *mut T) -> Result<*mut T> {
    NonNull::new(pointer)
        .map(NonNull::as_ptr)
        .ok_or(Error::FailedToCreateObject)
}

unsafe fn flatten(object: Object) {
    // SAFETY: the lock is held and the object is live.
    unsafe {
        lvgl::lv_obj_remove_flag(object, SCROLL);
        lvgl::lv_obj_set_style_bg_opa(object, 0, DEFAULT);
        lvgl::lv_obj_set_style_border_width(object, 0, DEFAULT);
        lvgl::lv_obj_set_style_pad_all(object, 0, DEFAULT);
        lvgl::lv_obj_set_style_radius(object, 0, DEFAULT);
    }
}

pub(crate) unsafe fn show(object: Object, visible: bool) {
    // SAFETY: the caller holds the lock and passes a live object.
    unsafe {
        let flag = lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN;
        if visible {
            lvgl::lv_obj_remove_flag(object, flag);
        } else {
            lvgl::lv_obj_add_flag(object, flag);
        }
    }
}

unsafe fn carousel(parent: Object, snap: lvgl::lv_scroll_snap_t) -> Result<Object> {
    // SAFETY: the lock is held and the parent is live.
    unsafe {
        let object = checked(lvgl::lv_obj_create(parent))?;
        flatten(object);
        lvgl::lv_obj_set_width(object, lvgl::lv_pct(100));
        lvgl::lv_obj_add_flag(
            object,
            SCROLL | BUBBLE | lvgl::lv_obj_flag_t_LV_OBJ_FLAG_SCROLL_ONE,
        );
        lvgl::lv_obj_remove_flag(object, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_SCROLL_ELASTIC);
        lvgl::lv_obj_set_scroll_dir(object, lvgl::lv_dir_t_LV_DIR_HOR);
        lvgl::lv_obj_set_scroll_snap_x(object, snap);
        lvgl::lv_obj_set_scrollbar_mode(object, lvgl::lv_scrollbar_mode_t_LV_SCROLLBAR_MODE_OFF);
        Ok(object)
    }
}

unsafe fn label(parent: Object, text: &str) -> Result<()> {
    // SAFETY: the lock is held. LVGL copies the text into its label.
    unsafe {
        let label = checked(lvgl::lv_label_create(parent))?;
        let text = CString::new(text).map_err(Error::NullCharacterInString)?;
        lvgl::lv_label_set_text(label, text.as_ptr());
        lvgl::lv_obj_set_width(label, lvgl::lv_pct(100));
        lvgl::lv_obj_set_height(label, fonts::get_font_small().line_height);
        lvgl::lv_label_set_long_mode(label, lvgl::lv_label_long_mode_t_LV_LABEL_LONG_MODE_DOTS);
        lvgl::lv_obj_set_style_text_align(
            label,
            lvgl::lv_text_align_t_LV_TEXT_ALIGN_CENTER,
            DEFAULT,
        );
        lvgl::lv_obj_set_style_text_font(label, fonts::get_font_small(), DEFAULT);
        Ok(())
    }
}

unsafe extern "C" fn update_dots(event: *mut lvgl::lv_event_t) {
    // SAFETY: both objects belong to the same live desk under the lock.
    unsafe { lvgl::lv_obj_invalidate(lvgl::lv_event_get_user_data(event).cast()) };
}

unsafe extern "C" fn draw_dots(event: *mut lvgl::lv_event_t) {
    // SAFETY: LVGL supplies a live draw layer and the desk owns the widgets.
    unsafe {
        let dots = lvgl::lv_event_get_current_target(event).cast();
        let pages = lvgl::lv_event_get_user_data(event).cast();
        let count = lvgl::lv_obj_get_child_count(pages) as i32;
        if count < 2 {
            return;
        }
        let width = lvgl::lv_obj_get_width(pages).max(1);
        let active = (lvgl::lv_obj_get_scroll_x(pages) + width / 2) / width;
        let step = Metrics::pixels(11).min((width / count).max(1));
        let diameter = Metrics::pixels(5).min(step);
        let layer = lvgl::lv_event_get_layer(event);
        let mut area = lvgl::lv_area_t::default();
        lvgl::lv_obj_get_coords(dots, &mut area);
        let y = (area.y1 + area.y2 - diameter + 1) / 2;
        let start = area.x1 + (width - (count - 1) * step - diameter) / 2;

        let mut style = lvgl::lv_draw_rect_dsc_t::default();
        lvgl::lv_draw_rect_dsc_init(&mut style);
        style.radius = lvgl::LV_RADIUS_CIRCLE as i32;
        style.bg_color = lvgl::lv_obj_get_style_text_color(dots, DEFAULT);
        for index in 0..count {
            let x = start + index * step;
            style.bg_opa = if active == index { 255 } else { 85 };
            lvgl::lv_draw_rect(
                layer,
                &style,
                &lvgl::lv_area_t {
                    x1: x,
                    y1: y,
                    x2: x + diameter - 1,
                    y2: y + diameter - 1,
                },
            );
        }
    }
}
