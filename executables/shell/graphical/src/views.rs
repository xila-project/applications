use alloc::{boxed::Box, ffi::CString, string::String, vec::Vec};
use core::{
    cell::Cell,
    ffi::c_void,
    ptr::{NonNull, null_mut},
};
use device::screen::Point;

use xila::graphics::{
    GraphicsGuard, InputGroup,
    color::Color,
    fonts,
    input::Key,
    logo::{Logo, LogoStyle},
    lvgl, theme,
};
use xila::{internationalization::t, log::warning};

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
const HIDDEN: lvgl::lv_obj_flag_t = lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN;

/// The value of [`Panels::lift`] and [`Panels::pull`] for a complete move.
pub(crate) const FULL: i32 = 1000;
/// Duration of every panel, window and card slide, in milliseconds.
pub(crate) const MOTION_DURATION: u32 = 150;
/// The desk follows the overview at this percentage of its speed.
const DESK_PARALLAX: i32 = 35;
/// The strip is transparent when the overview has risen by 1000 / 1.6 of [`FULL`].
const STRIP_FADE: i32 = 1600;
/// A card is transparent after this upward distance, in density-independent pixels.
const CARD_FADE_DISTANCE: i32 = 260;
/// The lowest opacity of a card that moves up.
const CARD_MINIMUM_OPACITY: i32 = 38;
/// A card that moved out returns after this time if its window stays open.
const CARD_RETURN_DELAY: u32 = 800;

// Desk geometry in density-independent pixels. The tiles share the width of the display in
// whole columns, and the rows share the height, so all margins are equal.
const TILE_WIDTH: i32 = 72;
const TILE_ICON: i32 = 44;
const TILE_GAP: i32 = 4;
const TILE_PADDING: i32 = 3;
/// The smallest tile width in half lines of its font, so that a name of about
/// twelve letters fits at each density.
const TILE_TEXT_HALF_LINES: i32 = 11;
// Compact desk geometry for displays whose smaller side is under
// COMPACT_DISPLAY density-independent pixels.
const COMPACT_DISPLAY: i32 = 300;
const COMPACT_TILE_WIDTH: i32 = 48;
const COMPACT_TILE_ICON: i32 = 36;
const COMPACT_TILE_PADDING: i32 = 2;
const DOTS_HEIGHT: i32 = 12;
const STRIP_HEIGHT: i32 = 42;
const STRIP_ICON_TOP: i32 = 2;
const PILL_HEIGHT: i32 = 5;
const PILL_REST: i32 = 4;
/// The largest rise of the pill when the window does not follow the finger.
const PILL_HINT: i32 = 24;

/// Height of the home indicator area below the application windows, in
/// display pixels: the pill and its rest distance above and below it.
/// The caller holds the graphics lock with a default display.
pub fn navigation_height() -> i32 {
    Metrics::pixels(PILL_HEIGHT + 2 * PILL_REST)
}

const OVERVIEW_PILL_TOP: i32 = 6;
const CARDS_TOP: i32 = 40;
const CARD_WIDTH: i32 = 128;
const CARD_HEIGHT: i32 = 200;
const CARD_GAP: i32 = 14;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Grid {
    width: i32,
    height: i32,
    pub(crate) columns: usize,
    rows: usize,
    icon: i32,
    dots: i32,
    tile_width: i32,
    tile_height: i32,
    gap: i32,
    pad: i32,
    compact: bool,
    strip: i32,
    bottom: i32,
    /// The space under the dots when no strip and no icons need more.
    pill: i32,
}

fn tile_font(compact: bool) -> &'static lvgl::lv_font_t {
    if compact {
        fonts::get_font_small()
    } else {
        fonts::get_font_medium()
    }
}

impl Grid {
    pub(crate) unsafe fn for_desk(root: Object) -> Self {
        // SAFETY: the lock is held and the caller has laid out the live root.
        unsafe {
            let width = lvgl::lv_obj_get_width(root).max(1);
            let height = lvgl::lv_obj_get_height(root).max(1);
            let display = lvgl::lv_obj_get_display(root);
            let compact = lvgl::lv_display_get_horizontal_resolution(display)
                .min(lvgl::lv_display_get_vertical_resolution(display))
                < Metrics::pixels(COMPACT_DISPLAY);
            let line = tile_font(compact).line_height;
            let (width_minimum, icon, pad) = if compact {
                (COMPACT_TILE_WIDTH, COMPACT_TILE_ICON, COMPACT_TILE_PADDING)
            } else {
                (TILE_WIDTH, TILE_ICON, TILE_PADDING)
            };
            let icon = Metrics::pixels(icon);
            let pad = Metrics::pixels(pad);
            let gap = Metrics::pixels(TILE_GAP);
            // A tile holds the icon, the row gap and one line of text.
            let row = icon + pad + line + 2 * pad;
            let dots = Metrics::pixels(DOTS_HEIGHT);
            // Hide the strip when it leaves no space for one row of tiles.
            let strip = Some(Metrics::pixels(STRIP_HEIGHT))
                .filter(|strip| height - strip - 2 * gap - dots / 2 >= row)
                .unwrap_or(0);
            // Without the strip, keep the dots above the pill.
            let pill = Metrics::pixels(PILL_REST + PILL_HEIGHT + 2);
            let bottom = if strip > 0 { strip } else { pill };
            let area = (height - bottom).max(1);
            let smallest = Metrics::pixels(width_minimum).max(line * TILE_TEXT_HALF_LINES / 2);
            let columns = ((width - gap) / (smallest + gap)).max(1);
            let tile_width = ((width - (columns + 1) * gap) / columns).max(1);
            // The dots may cover the space under the last row.
            let usable = (area - dots / 2).max(1);
            let rows = ((usable - gap) / (row + gap)).max(1);
            let tile_height = row.min(usable - 2 * gap).max(1);
            let icon = icon
                .min(tile_width - 2 * pad)
                .min(tile_height - line - 3 * pad)
                .max(0);
            let grid = Self {
                width,
                height: area,
                columns: columns as usize,
                rows: rows as usize,
                icon,
                dots,
                tile_width,
                tile_height,
                gap,
                pad,
                compact,
                strip,
                bottom,
                pill,
            };
            // The icon holds a line of text. Without that space, the tile is
            // the name only.
            if icon < line {
                grid.text_only(line)
            } else {
                grid
            }
        }
    }

    /// Reserve one line of text before the padding, the dots and the gaps.
    fn text_only(self, line: i32) -> Self {
        let pad = self.pad.min((self.height - line) / 2).max(0);
        let tile_height = line + 2 * pad;
        let free = (self.height - tile_height).max(0);
        let dots = if free >= self.dots { self.dots } else { 0 };
        let gap = self.gap.min((free - dots) / 2);
        let rows = ((self.height - dots - gap) / (tile_height + gap)).max(1) as usize;
        Self {
            icon: 0,
            pad,
            tile_height,
            dots,
            gap,
            rows,
            ..self
        }
    }

    /// The height of the pages, the space under the dots and the space over,
    /// between and under the rows. An empty strip gives its space to the rows.
    /// The number of rows does not change, so no tile moves to another page.
    fn rows_layout(&self, strip_used: bool) -> (i32, i32, i32) {
        let bottom = if strip_used { self.bottom } else { self.pill };
        let height = (self.height + self.bottom - bottom).max(1);
        let rows = self.rows as i32;
        let row_gap = ((height - self.dots - rows * self.tile_height) / (rows + 1)).max(0);
        (height, bottom, row_gap)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum View {
    Application,
    Desk,
    Overview,
}

impl View {
    pub(crate) fn positions(self) -> (i32, i32) {
        match self {
            Self::Application => (0, 0),
            Self::Desk => (FULL, 0),
            Self::Overview => (FULL, FULL),
        }
    }
}

/// The objects that move during navigation and their positions.
///
/// `lift` is how far the application window has moved up, and `pull` is how
/// far the overview has moved up, both from 0 to [`FULL`]. The application is
/// in front at `lift == 0`, the desk at `lift == FULL && pull == 0` and the
/// overview at `pull == FULL`. Only translation and the opacity of the small
/// strip change, so LVGL allocates no layer.
pub(crate) struct Panels {
    pub(crate) root: Object,
    pub(crate) desk: Object,
    pub(crate) overview: Object,
    pub(crate) cards: Object,
    pub(crate) strip: Object,
    pub(crate) pages: Object,
    pub(crate) pill: Object,
    /// A line under the window during a lift.
    edge: Object,
    /// The application window that the lift moves, or null.
    pub(crate) window: Object,
    pub(crate) view: View,
    pub(crate) lift: i32,
    pub(crate) pull: i32,
    /// The pill rise in pixels when the window does not follow the finger.
    pub(crate) hint: i32,
    /// Set when the lifted window closes: the gesture must end.
    pub(crate) cancel: bool,
    targets: [i32; 2],
    /// The input group of the shell views. Compare it, never dereference it:
    /// the views delete the group after the input callbacks stop.
    keyboard: *mut lvgl::lv_group_t,
    /// The background logo of the desk, or null when it does not fit.
    logo: Cell<Object>,
    logo_factor: Cell<u8>,
}

impl Panels {
    pub(crate) unsafe fn focused_card(&self) -> Option<usize> {
        // SAFETY: the caller holds the lock over the keyboard group and its members.
        unsafe {
            let button = lvgl::lv_group_get_focused(self.keyboard);
            if !button.is_null() && lvgl::lv_obj_get_parent(button) == self.cards {
                Some(identifier(button))
            } else {
                None
            }
        }
    }

    pub(crate) unsafe fn focused_action(&self) -> Option<Action> {
        // SAFETY: the caller holds the lock over the keyboard group and its members.
        unsafe {
            let button = lvgl::lv_group_get_focused(self.keyboard);
            if button.is_null() {
                return None;
            }
            let parent = lvgl::lv_obj_get_parent(button);
            match self.view {
                View::Overview if parent == self.cards => Some(Action::Open(identifier(button))),
                View::Desk if parent == self.strip => Some(Action::Open(identifier(button))),
                View::Desk if parent != self.cards => Some(Action::Launch(identifier(button))),
                _ => None,
            }
        }
    }

    /// True when the group belongs to the shell: the group of the shell views
    /// or the group of the applications. A Core modal that holds the keypad
    /// uses its own group, and the shell must leave that keypad alone.
    ///
    /// # Safety
    ///
    /// The caller holds the graphics lock.
    pub(crate) unsafe fn owns_keypad(&self, group: *mut lvgl::lv_group_t) -> bool {
        // SAFETY: the caller holds the lock. The comparison reads no group.
        !group.is_null()
            && (group == self.keyboard || group == unsafe { lvgl::lv_group_get_default() })
    }

    /// True when a press at `x` on `object` is on the home indicator of an
    /// application. The parent of the desk takes the press only in the area
    /// below the application window. A dialog, a keyboard or a window there
    /// takes the press itself.
    ///
    /// # Safety
    ///
    /// The caller holds the graphics lock.
    pub(crate) unsafe fn indicator_pressed(&self, object: Object, x: i32) -> bool {
        // SAFETY: the caller holds the lock. The root and the pill are live.
        unsafe {
            let mut area = lvgl::lv_area_t::default();
            lvgl::lv_obj_get_coords(self.pill, &mut area);
            object == lvgl::lv_obj_get_parent(self.root) && (area.x1..=area.x2).contains(&x)
        }
    }

    pub(crate) unsafe fn height(&self) -> i32 {
        // SAFETY: the caller holds the lock and the root is live.
        unsafe { lvgl::lv_obj_get_height(self.root).max(1) }
    }

    /// Move every object to the current `lift` and `pull`.
    pub(crate) unsafe fn place(&mut self) {
        // SAFETY: the caller holds the lock. Desk clears `window` when it closes.
        unsafe {
            // Without an application in front or a window to move, the desk
            // is up.
            if self.view != View::Application && self.window.is_null() {
                self.lift = FULL;
            }
            self.lift = self.lift.clamp(0, FULL);
            self.pull = self.pull.clamp(0, FULL);
            let height = self.height();
            let lift = scale(self.lift, height);
            let pull = scale(self.pull, height);
            if !self.window.is_null() {
                lvgl::lv_obj_set_y(self.window, -lift);
            }
            show(self.root, self.view != View::Application || self.lift > 0);
            lvgl::lv_obj_set_y(self.edge, height - lift);
            show(
                self.edge,
                !self.window.is_null() && self.lift > 0 && self.lift < FULL,
            );
            lvgl::lv_obj_set_y(self.desk, -pull * DESK_PARALLAX / 100);
            let gap = Metrics::pixels(4);
            let overview = scale(FULL - self.pull, height + gap);
            lvgl::lv_obj_set_y(self.overview, overview);
            show(self.overview, self.pull > 0);
            let fade = (255 - self.pull * 255 * 1000 / STRIP_FADE / FULL).clamp(0, 255);
            lvgl::lv_obj_set_style_opa(self.strip, fade as u8, DEFAULT);
            let header =
                height - overview - Metrics::pixels(OVERVIEW_PILL_TOP + PILL_HEIGHT + PILL_REST);
            let hint = self.hint.clamp(0, Metrics::pixels(PILL_HINT));
            let rise = (hint + pull * DESK_PARALLAX / 100).max(header);
            lvgl::lv_obj_set_y(self.pill, -Metrics::pixels(PILL_REST) - rise);
        }
    }

    /// Stop the panel animations so that a finger can take over.
    pub(crate) unsafe fn stop(&mut self) {
        // SAFETY: the caller holds the lock. The fields are the animation keys.
        unsafe {
            lvgl::lv_anim_delete((&raw mut self.lift).cast(), None);
            lvgl::lv_anim_delete((&raw mut self.pull).cast(), None);
        }
    }

    /// Slide the lift and pull to the given values. `None` keeps a value.
    pub(crate) unsafe fn animate(&mut self, lift: Option<i32>, pull: Option<i32>) {
        // SAFETY: the caller holds the lock. Views::delete stops the
        // animations before it frees the panels.
        unsafe {
            let this: *mut Self = self;
            for (index, target, value, execute) in [
                (
                    0,
                    lift,
                    &raw mut self.lift,
                    move_lift as unsafe extern "C" fn(_, _),
                ),
                (1, pull, &raw mut self.pull, move_pull),
            ] {
                let Some(target) = target else {
                    continue;
                };
                let running = !lvgl::lv_anim_get(value.cast(), None).is_null();
                if running && self.targets[index] == target {
                    continue;
                }
                self.targets[index] = target;
                lvgl::lv_anim_delete(value.cast(), None);
                if *value == target {
                    if index == 0 {
                        self.settle();
                    }
                    continue;
                }
                let mut animation = lvgl::lv_anim_t::default();
                lvgl::lv_anim_init(&mut animation);
                lvgl::lv_anim_set_var(&mut animation, value.cast());
                lvgl::lv_anim_set_user_data(&mut animation, this.cast());
                lvgl::lv_anim_set_custom_exec_cb(&mut animation, Some(execute));
                lvgl::lv_anim_set_values(&mut animation, *value, target);
                lvgl::lv_anim_set_duration(&mut animation, MOTION_DURATION);
                lvgl::lv_anim_set_path_cb(&mut animation, Some(lvgl::lv_anim_path_ease_out));
                if index == 0 {
                    lvgl::lv_anim_set_completed_cb(&mut animation, Some(lifted));
                }
                if lvgl::lv_anim_start(&animation).is_null() {
                    *value = target;
                    if index == 0 {
                        self.settle();
                    }
                }
            }
            self.place();
        }
    }

    /// Release the window once the lift is complete in either direction.
    pub(crate) unsafe fn settle(&mut self) {
        // SAFETY: the caller holds the lock and `window` is null or live.
        unsafe {
            if self.window.is_null() || (self.lift != 0 && self.lift != FULL) {
                return;
            }
            if self.lift == FULL && self.view != View::Application {
                show(self.window, false);
                lvgl::lv_obj_set_y(self.window, 0);
                self.window = null_mut();
            } else if self.lift == 0 {
                lvgl::lv_obj_set_y(self.window, 0);
                self.window = null_mut();
            }
            self.place();
        }
    }
}

fn scale(value: i32, size: i32) -> i32 {
    value * size / FULL
}

unsafe extern "C" fn move_lift(animation: *mut lvgl::lv_anim_t, value: i32) {
    // SAFETY: the animation belongs to live panels under the graphics lock.
    unsafe {
        let panels = &mut *lvgl::lv_anim_get_user_data(animation).cast::<Panels>();
        panels.lift = value;
        panels.place();
    }
}

unsafe extern "C" fn move_pull(animation: *mut lvgl::lv_anim_t, value: i32) {
    // SAFETY: the animation belongs to live panels under the graphics lock.
    unsafe {
        let panels = &mut *lvgl::lv_anim_get_user_data(animation).cast::<Panels>();
        panels.pull = value;
        panels.place();
    }
}

unsafe extern "C" fn lifted(animation: *mut lvgl::lv_anim_t) {
    // SAFETY: the animation belongs to live panels under the graphics lock.
    unsafe { (*lvgl::lv_anim_get_user_data(animation).cast::<Panels>()).settle() };
}

/// Move a card up by `offset` pixels and fade it with the distance.
pub(crate) unsafe fn set_card_offset(card: Object, offset: i32) {
    // SAFETY: the caller holds the lock and the card is live.
    unsafe {
        let offset = offset.min(0);
        lvgl::lv_obj_set_style_translate_y(card, offset, DEFAULT);
        let fade = Metrics::pixels(CARD_FADE_DISTANCE);
        let opacity = (255 + offset * 255 / fade).clamp(CARD_MINIMUM_OPACITY, 255);
        lvgl::lv_obj_set_style_opa(card, opacity as u8, DEFAULT);
    }
}

pub(crate) unsafe fn card_offset(card: Object) -> i32 {
    // SAFETY: the caller holds the lock and the card is live.
    unsafe { lvgl::lv_obj_get_style_translate_y(card, lvgl::LV_PART_MAIN) }
}

unsafe extern "C" fn move_card(card: *mut c_void, value: i32) {
    // SAFETY: LVGL deletes the animation with the card.
    unsafe { set_card_offset(card.cast(), value) };
}

/// Slide a card back to its place, or out of the panel. A card that moved
/// out returns after a delay: a window that closes deletes it before that.
pub(crate) unsafe fn release_card(card: Object, close: bool) {
    // SAFETY: the caller holds the lock and the card is live.
    unsafe {
        let start = card_offset(card);
        let out = -lvgl::lv_obj_get_height(lvgl::lv_obj_get_parent(card)).max(1);
        let slide = |from, to, delay| {
            let mut animation = lvgl::lv_anim_t::default();
            lvgl::lv_anim_init(&mut animation);
            lvgl::lv_anim_set_var(&mut animation, card.cast());
            lvgl::lv_anim_set_exec_cb(&mut animation, Some(move_card));
            lvgl::lv_anim_set_values(&mut animation, from, to);
            lvgl::lv_anim_set_duration(&mut animation, MOTION_DURATION);
            lvgl::lv_anim_set_delay(&mut animation, delay);
            lvgl::lv_anim_set_early_apply(&mut animation, delay == 0);
            lvgl::lv_anim_set_path_cb(&mut animation, Some(lvgl::lv_anim_path_ease_out));
            if lvgl::lv_anim_start(&animation).is_null() {
                set_card_offset(card, to);
            }
        };
        lvgl::lv_anim_delete(card.cast(), Some(move_card));
        if close {
            slide(start, out, 0);
            slide(out, 0, MOTION_DURATION + CARD_RETURN_DELAY);
        } else {
            slide(start, 0, 0);
        }
    }
}

pub(crate) struct Views {
    pub(crate) panels: Box<Panels>,
    keyboard: Option<InputGroup>,
    dots: Object,
    /// Whether the last layout of the rows left space for strip icons.
    strip_used: Cell<Option<bool>>,
}

impl Views {
    pub(crate) unsafe fn new(parent: Object, guard: &mut GraphicsGuard<'_>) -> Result<Self> {
        // SAFETY: the lock is held and the caller keeps the parent alive.
        unsafe {
            let root = checked(lvgl::lv_obj_create(parent))?;
            let pill = match create_pill() {
                Ok(pill) => pill,
                Err(error) => {
                    lvgl::lv_obj_delete(root);
                    return Err(error);
                }
            };
            let result = Self::populate(root, pill, guard);
            if result.is_err() {
                lvgl::lv_obj_delete(root);
                lvgl::lv_obj_delete(pill);
            }
            result
        }
    }

    unsafe fn populate(root: Object, pill: Object, guard: &mut GraphicsGuard<'_>) -> Result<Self> {
        // SAFETY: root is a new child of the shell layout under the lock.
        unsafe {
            flatten(root);
            lvgl::lv_obj_add_flag(root, BUBBLE);
            theme::set_surface(root, theme::Surface::Background);
            lvgl::lv_obj_set_style_bg_opa(root, 255, DEFAULT);
            lvgl::lv_obj_set_size(root, lvgl::lv_pct(100), lvgl::lv_pct(100));

            let desk = panel(root)?;
            let pages = carousel(desk, lvgl::lv_scroll_snap_t_LV_SCROLL_SNAP_START)?;

            let strip = checked(lvgl::lv_obj_create(desk))?;
            flatten(strip);
            // The strip covers the rows while it is empty: only its icons
            // take taps.
            lvgl::lv_obj_remove_flag(strip, CLICK);
            lvgl::lv_obj_add_flag(strip, BUBBLE);
            lvgl::lv_obj_set_width(strip, lvgl::lv_pct(100));
            lvgl::lv_obj_set_height(strip, Metrics::pixels(STRIP_HEIGHT));
            lvgl::lv_obj_align(strip, lvgl::lv_align_t_LV_ALIGN_BOTTOM_MID, 0, 0);
            lvgl::lv_obj_set_style_pad_top(strip, Metrics::pixels(STRIP_ICON_TOP), DEFAULT);
            lvgl::lv_obj_set_style_pad_column(strip, Metrics::pixels(8), DEFAULT);
            lvgl::lv_obj_set_flex_flow(strip, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_ROW);
            lvgl::lv_obj_set_flex_align(
                strip,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_START,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_START,
            );

            let dots = checked(lvgl::lv_obj_create(desk))?;
            flatten(dots);
            lvgl::lv_obj_remove_flag(dots, CLICK);
            lvgl::lv_obj_set_width(dots, lvgl::lv_pct(100));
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

            let overview = panel(root)?;
            theme::set_surface(overview, theme::Surface::Background);
            lvgl::lv_obj_set_style_bg_opa(overview, 255, DEFAULT);
            let title = checked(lvgl::lv_label_create(overview))?;
            let text = CString::new(t!("overview.title")).map_err(Error::NullCharacterInString)?;
            lvgl::lv_label_set_text(title, text.as_ptr());
            lvgl::lv_obj_set_style_text_font(title, fonts::get_font_small(), DEFAULT);
            if let Some(color) =
                theme::get_palette_color(title, theme::PaletteColor::MutedForeground)
            {
                lvgl::lv_obj_set_style_text_color(title, color.into_lvgl_color(), DEFAULT);
            }
            lvgl::lv_obj_align(
                title,
                lvgl::lv_align_t_LV_ALIGN_TOP_MID,
                0,
                Metrics::pixels(OVERVIEW_PILL_TOP + PILL_HEIGHT + 4),
            );
            let cards = carousel(overview, lvgl::lv_scroll_snap_t_LV_SCROLL_SNAP_CENTER)?;
            lvgl::lv_obj_set_flex_flow(cards, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_ROW);
            lvgl::lv_obj_set_flex_align(
                cards,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_START,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
            );
            lvgl::lv_obj_set_style_pad_column(cards, Metrics::pixels(CARD_GAP), DEFAULT);

            let edge = checked(lvgl::lv_obj_create(root))?;
            flatten(edge);
            lvgl::lv_obj_remove_flag(edge, CLICK);
            lvgl::lv_obj_set_size(edge, lvgl::lv_pct(100), Metrics::pixels(1));
            lvgl::lv_obj_set_style_bg_opa(edge, 255, DEFAULT);
            if let Some(color) = theme::get_palette_color(edge, theme::PaletteColor::Border) {
                lvgl::lv_obj_set_style_bg_color(edge, color.into_lvgl_color(), DEFAULT);
            }

            let keyboard = guard.with_lvgl(InputGroup::create)??;
            let mut panels = Box::new(Panels {
                root,
                desk,
                overview,
                cards,
                strip,
                pages,
                pill,
                edge,
                window: null_mut(),
                view: View::Desk,
                lift: FULL,
                pull: 0,
                hint: 0,
                cancel: false,
                targets: [FULL, 0],
                keyboard: keyboard.as_ptr(),
                logo: Cell::new(null_mut()),
                logo_factor: Cell::new(0),
            });
            panels.place();
            let data: *mut Panels = &raw mut *panels;
            for (code, callback) in [
                (
                    lvgl::lv_event_code_t_LV_EVENT_SCROLL_BEGIN,
                    hide_logo as unsafe extern "C" fn(_),
                ),
                (
                    lvgl::lv_event_code_t_LV_EVENT_SCROLL_END,
                    place_logo_after_scroll,
                ),
            ] {
                lvgl::lv_obj_add_event_cb(pages, Some(callback), code, data.cast());
            }
            Ok(Self {
                panels,
                keyboard: Some(keyboard),
                dots,
                strip_used: Cell::new(None),
            })
        }
    }

    pub(crate) fn keyboard(&self) -> *mut lvgl::lv_group_t {
        self.keyboard.as_ref().expect("The views are live").as_ptr()
    }

    pub(crate) unsafe fn delete(&mut self, guard: &mut GraphicsGuard<'_>) {
        // SAFETY: the lock excludes callbacks and self owns these objects.
        unsafe {
            self.panels.stop();
            lvgl::lv_obj_remove_event_cb_with_user_data(
                self.panels.pages,
                Some(update_dots),
                self.dots.cast(),
            );
            if let Some(keyboard) = self.keyboard.take()
                && let Err(error) = guard.with_lvgl(|session| keyboard.delete(session))
            {
                // The group stays in Core's registry until the shutdown sweep.
                warning!("Failed to delete the keyboard group: {error:?}");
            }
            lvgl::lv_obj_delete(self.panels.pill);
            lvgl::lv_obj_delete(self.panels.root);
        }
    }

    pub(crate) unsafe fn clear_pages(&self) {
        // SAFETY: Desk owns the carousel. LVGL removes its old group members.
        unsafe {
            if lvgl::lv_obj_get_child_count(self.panels.pages) != 0 {
                lvgl::lv_obj_clean(self.panels.pages);
            }
            self.panels.set_logo(0);
        }
    }

    pub(crate) unsafe fn clear_cards(&self) {
        // SAFETY: Desk owns the carousel. LVGL removes its old group members.
        unsafe {
            if lvgl::lv_obj_get_child_count(self.panels.cards) != 0 {
                lvgl::lv_obj_clean(self.panels.cards);
            }
        }
    }

    pub(crate) unsafe fn clear_strip(&self) {
        // SAFETY: the graphics lock is held and the strip belongs to Views.
        unsafe {
            if lvgl::lv_obj_get_child_count(self.panels.strip) != 0 {
                lvgl::lv_obj_clean(self.panels.strip);
            }
        }
    }

    pub(crate) unsafe fn add_strip_icon(
        &self,
        identifier: usize,
        icon: &str,
        color: Color,
    ) -> Result<()> {
        // SAFETY: the graphics lock is held and the strip belongs to Views.
        unsafe {
            let button = self.button(self.panels.strip, identifier)?;
            lvgl::lv_obj_set_size(button, Metrics::pixels(26), Metrics::pixels(26));
            lvgl::lv_obj_set_style_pad_all(button, Metrics::pixels(1), DEFAULT);
            lvgl::lv_theme_shadcn_set_variant(
                button,
                lvgl::lv_theme_shadcn_variant_t_LV_THEME_SHADCN_VARIANT_GHOST,
            );
            create_icon(button, color, icon, Metrics::pixels(24))?;
        }
        Ok(())
    }

    pub(crate) unsafe fn build_pages(
        &mut self,
        grid: Grid,
        entries: Vec<ShortcutEntry>,
        paths: &mut Vec<String>,
    ) -> Result<()> {
        // SAFETY: the graphics lock is held and all widgets belong to Desk.
        unsafe {
            if grid.strip == 0 {
                self.clear_strip();
            }
            let panels = &mut *self.panels;
            let pages = panels.pages;
            show(panels.strip, grid.strip > 0);
            panels.place();
            lvgl::lv_obj_set_height(self.dots, grid.dots);
            // No rows are placed yet, also if a tile fails.
            self.strip_used.set(None);
            let per_page = grid.rows * grid.columns;
            let mut page = pages;
            // LVGL cannot show a text that holds a null character.
            let entries = entries
                .into_iter()
                .filter(|shortcut| !shortcut.name.contains('\0') && !shortcut.icon.contains('\0'));
            let built = 'build: {
                for shortcut in entries {
                    let index = paths.len();
                    if index.is_multiple_of(per_page) {
                        page = match checked(lvgl::lv_obj_create(pages)) {
                            Ok(page) => page,
                            Err(error) => break 'build Err(error),
                        };
                        flatten(page);
                        lvgl::lv_obj_add_flag(page, BUBBLE);
                        lvgl::lv_obj_set_width(page, grid.width);
                        lvgl::lv_obj_set_x(page, (index / per_page) as i32 * grid.width);
                    }
                    let button = match self.button(page, index) {
                        Ok(button) => button,
                        Err(error) => break 'build Err(error),
                    };
                    if let Err(error) = fill_tile(button, &shortcut, grid, index % per_page) {
                        lvgl::lv_obj_delete(button);
                        break 'build Err(error);
                    }
                    paths.push(shortcut.path);
                }
                Ok(())
            };
            lvgl::lv_obj_scroll_to_x(pages, 0, false);
            self.place_rows(grid);
            built
        }
    }

    /// Set the vertical positions of the rows and of the dots. Call it after a
    /// change of the strip icons.
    pub(crate) unsafe fn place_rows(&self, grid: Grid) {
        // SAFETY: the graphics lock is held and the pages belong to Views.
        unsafe {
            let used = lvgl::lv_obj_get_child_count(self.panels.strip) != 0;
            if self.strip_used.replace(Some(used)) == Some(used) {
                return;
            }
            let (height, bottom, row_gap) = grid.rows_layout(used);
            let pages = self.panels.pages;
            lvgl::lv_obj_set_height(pages, height);
            lvgl::lv_obj_align(self.dots, lvgl::lv_align_t_LV_ALIGN_BOTTOM_MID, 0, -bottom);
            for index in 0..lvgl::lv_obj_get_child_count(pages) as i32 {
                let page = lvgl::lv_obj_get_child(pages, index);
                lvgl::lv_obj_set_height(page, height);
                for tile in 0..lvgl::lv_obj_get_child_count(page) as usize {
                    let row = (tile / grid.columns) as i32;
                    lvgl::lv_obj_set_y(
                        lvgl::lv_obj_get_child(page, tile as i32),
                        row_gap + row * (grid.tile_height + row_gap),
                    );
                }
            }
            lvgl::lv_obj_invalidate(self.dots);
            // The logo takes the space under the last row.
            lvgl::lv_obj_update_layout(pages);
            self.panels.place_logo();
        }
    }

    /// Size the card row below the overview title.
    pub(crate) unsafe fn prepare_cards(&self) {
        // SAFETY: the graphics lock is held and the cards belong to Views.
        unsafe {
            let panels = &*self.panels;
            let title = Metrics::pixels(OVERVIEW_PILL_TOP + PILL_HEIGHT + 8)
                + fonts::get_font_small().line_height;
            let top = Metrics::pixels(CARDS_TOP).max(title);
            // Keep a margin under the cards like the space over them.
            let height = ((panels.height() - top) * 8 / 9).max(1);
            lvgl::lv_obj_set_pos(panels.cards, 0, top);
            lvgl::lv_obj_set_height(panels.cards, height);
            let width = lvgl::lv_obj_get_width(panels.root);
            let card = card_width(width);
            lvgl::lv_obj_set_style_pad_hor(panels.cards, (width - card).max(0) / 2, DEFAULT);
        }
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
            let panels = &*self.panels;
            let width = lvgl::lv_obj_get_width(panels.root);
            let card = self.button(panels.cards, identifier)?;
            let available = (lvgl::lv_obj_get_height(panels.cards) - Metrics::pixels(12)).max(1);
            let height = Metrics::pixels(CARD_HEIGHT).min(available);
            lvgl::lv_obj_set_size(card, card_width(width), height);
            lvgl::lv_obj_set_style_pad_all(card, Metrics::pixels(6), DEFAULT);
            lvgl::lv_obj_set_style_pad_row(card, Metrics::pixels(4), DEFAULT);
            theme::set_surface(card, theme::Surface::Muted);
            let size = Metrics::pixels(48).min(height / 3).max(1);
            create_icon(card, color, icon, size)?;
            label(card, name, fonts::get_font_small())?;
            if !title.is_empty() && title != name {
                label(card, title, fonts::get_font_small())?;
            }
        }
        Ok(())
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
            lvgl::lv_group_add_obj(self.keyboard(), button);
            Ok(button)
        }
    }

    unsafe fn in_overview(&self, button: Object) -> bool {
        // SAFETY: the caller holds the lock and passes a live button.
        unsafe { lvgl::lv_obj_get_parent(button) == self.panels.cards }
    }

    pub(crate) unsafe fn focus_overview(&self, identifier: usize) {
        // SAFETY: the lock covers the carousel and its child buttons.
        unsafe {
            let cards = self.panels.cards;
            let card = (0..lvgl::lv_obj_get_child_count(cards) as i32)
                .map(|index| lvgl::lv_obj_get_child(cards, index))
                .find(|&card| self::identifier(card) == identifier)
                .unwrap_or_else(|| lvgl::lv_obj_get_child(cards, 0));
            if !card.is_null() {
                lvgl::lv_group_focus_obj(card);
                lvgl::lv_obj_update_layout(cards);
                self.center_card(card, false);
            }
        }
    }

    unsafe fn center_card(&self, card: Object, animate: bool) {
        // SAFETY: the card and its carousel stay live under the graphics lock.
        unsafe {
            let cards = self.panels.cards;
            let mut card_area = lvgl::lv_area_t::default();
            let mut carousel_area = lvgl::lv_area_t::default();
            lvgl::lv_obj_get_coords(card, &mut card_area);
            lvgl::lv_obj_get_coords(cards, &mut carousel_area);
            let distance = (card_area.x1 + card_area.x2 - carousel_area.x1 - carousel_area.x2) / 2;
            lvgl::lv_obj_scroll_to_x(cards, lvgl::lv_obj_get_scroll_x(cards) + distance, animate);
        }
    }

    /// Move the focus inside the visible panel: the cards of the overview,
    /// or the shortcuts and strip icons of the desk.
    pub(crate) unsafe fn move_focus(&self, key: Key, columns: usize, overview: bool) {
        // SAFETY: the lock covers the group. All members belong to the view.
        unsafe {
            let count = lvgl::lv_group_get_obj_count(self.keyboard()) as i32;
            let step = match key {
                Key::Left => -1,
                Key::Right => 1,
                Key::Up if !overview => -(columns as i32),
                Key::Down if !overview => columns as i32,
                _ => return,
            };
            let member = |index: i32| {
                lvgl::lv_group_get_obj_by_index(self.keyboard(), index.rem_euclid(count) as u32)
            };
            let focused = lvgl::lv_group_get_focused(self.keyboard());
            let members: Vec<i32> = (0..count)
                .filter(|&index| self.in_overview(member(index)) == overview)
                .collect();
            if members.is_empty() {
                return;
            }
            let position = members
                .iter()
                .position(|&index| member(index) == focused)
                .map_or(0, |position| position as i32 + step);
            let button = member(members[position.rem_euclid(members.len() as i32) as usize]);
            lvgl::lv_group_focus_obj(button);
            if overview {
                self.center_card(button, true);
            } else if lvgl::lv_obj_get_parent(button) != self.panels.strip {
                lvgl::lv_obj_scroll_to_view(lvgl::lv_obj_get_parent(button), true);
            }
        }
    }
}

fn card_width(width: i32) -> i32 {
    Metrics::pixels(CARD_WIDTH).min(width * 3 / 4).max(1)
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

pub(crate) fn checked<T>(pointer: *mut T) -> Result<*mut T> {
    NonNull::new(pointer)
        .map(NonNull::as_ptr)
        .ok_or(Error::FailedToCreateObject)
}

unsafe fn create_pill() -> Result<Object> {
    // SAFETY: the caller holds the graphics lock.
    unsafe {
        let pill = checked(lvgl::lv_obj_create(lvgl::lv_layer_top()))?;
        lvgl::lv_obj_remove_flag(pill, CLICK | SCROLL);
        lvgl::lv_obj_set_size(pill, lvgl::lv_pct(25), Metrics::pixels(PILL_HEIGHT));
        lvgl::lv_obj_set_style_radius(pill, lvgl::LV_RADIUS_CIRCLE as i32, DEFAULT);
        lvgl::lv_obj_set_style_border_width(pill, 0, DEFAULT);
        if let Some(color) = theme::get_palette_color(pill, theme::PaletteColor::Foreground) {
            lvgl::lv_obj_set_style_bg_color(pill, color.into_lvgl_color(), DEFAULT);
        }
        lvgl::lv_obj_set_style_bg_opa(pill, 145, DEFAULT);
        lvgl::lv_obj_align(
            pill,
            lvgl::lv_align_t_LV_ALIGN_BOTTOM_MID,
            0,
            -Metrics::pixels(PILL_REST),
        );
        Ok(pill)
    }
}

const LOGO_MAXIMUM_FACTOR: u8 = 4;
const LOGO_MARGIN: i32 = 8;

impl Panels {
    /// Outline the logo in the free area under the last row of the visible
    /// page, so that it never crosses a tile. A full page has no logo.
    unsafe fn place_logo(&self) {
        // SAFETY: the caller holds the graphics lock and the pages are live.
        unsafe {
            let pages = self.pages;
            let width = lvgl::lv_obj_get_width(pages).max(1);
            let index = (lvgl::lv_obj_get_scroll_x(pages) + width / 2) / width;
            let page = lvgl::lv_obj_get_child(pages, index);
            let mut top = 0;
            if !page.is_null() {
                for child in 0..lvgl::lv_obj_get_child_count(page) as i32 {
                    let tile = lvgl::lv_obj_get_child(page, child);
                    top = top.max(lvgl::lv_obj_get_y(tile) + lvgl::lv_obj_get_height(tile));
                }
            }
            let bottom = lvgl::lv_obj_get_height(pages) - Metrics::pixels(DOTS_HEIGHT);
            let margin = Metrics::pixels(LOGO_MARGIN);
            let available = Point::new(
                (width - 2 * margin).clamp(0, i16::MAX as i32) as i16,
                (bottom - top - 2 * margin).clamp(0, i16::MAX as i32) as i16,
            );
            let factor = Logo::get_factor(available).min(LOGO_MAXIMUM_FACTOR);
            self.set_logo(factor);
            let logo = self.logo.get();
            if !logo.is_null() {
                let size = Logo::BASE_SIZE.get_y() as i32 * factor as i32;
                lvgl::lv_obj_align(
                    logo,
                    lvgl::lv_align_t_LV_ALIGN_TOP_MID,
                    0,
                    top + (bottom - top - size) / 2,
                );
                show(logo, true);
            }
        }
    }

    /// Create the logo at `factor`, or delete it at 0, so that a hidden
    /// logo uses no memory.
    unsafe fn set_logo(&self, factor: u8) {
        // SAFETY: the caller holds the graphics lock and the desk is live.
        unsafe {
            if factor == self.logo_factor.get() {
                return;
            }
            let previous = self.logo.replace(null_mut());
            if !previous.is_null() {
                lvgl::lv_obj_delete(previous);
            }
            self.logo_factor.set(0);
            if factor == 0 {
                return;
            }
            let Ok(logo) =
                Logo::new_with_style(self.desk, factor, Color::BLACK, LogoStyle::Outline)
            else {
                return;
            };
            logo.follow_palette_color(theme::PaletteColor::Input);
            // The desk owns the object from now on: deleting the root deletes it.
            let object = logo.into_inner_object();
            lvgl::lv_obj_add_flag(object, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_OVERFLOW_VISIBLE);
            lvgl::lv_obj_remove_flag(object, CLICK);
            lvgl::lv_obj_move_to_index(object, 0);
            self.logo.set(object);
            self.logo_factor.set(factor);
        }
    }
}

unsafe extern "C" fn hide_logo(event: *mut lvgl::lv_event_t) {
    // SAFETY: the root deletes the pages, and their callbacks, before the
    // panels are freed.
    unsafe {
        let logo = (*lvgl::lv_event_get_user_data(event).cast::<Panels>())
            .logo
            .get();
        if !logo.is_null() {
            show(logo, false);
        }
    }
}

unsafe extern "C" fn place_logo_after_scroll(event: *mut lvgl::lv_event_t) {
    // SAFETY: the root deletes the pages, and their callbacks, before the
    // panels are freed.
    unsafe { (*lvgl::lv_event_get_user_data(event).cast::<Panels>()).place_logo() };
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

unsafe fn panel(parent: Object) -> Result<Object> {
    // SAFETY: the lock is held and the parent is live.
    unsafe {
        let object = checked(lvgl::lv_obj_create(parent))?;
        flatten(object);
        lvgl::lv_obj_add_flag(object, BUBBLE);
        lvgl::lv_obj_set_size(object, lvgl::lv_pct(100), lvgl::lv_pct(100));
        Ok(object)
    }
}

pub(crate) unsafe fn show(object: Object, visible: bool) {
    // SAFETY: the caller holds the lock and passes a live object.
    unsafe {
        if visible == lvgl::lv_obj_has_flag(object, HIDDEN) {
            if visible {
                lvgl::lv_obj_remove_flag(object, HIDDEN);
            } else {
                lvgl::lv_obj_add_flag(object, HIDDEN);
            }
        }
    }
}

pub(crate) unsafe fn visible(object: Object) -> bool {
    // SAFETY: the caller holds the lock and passes a live object.
    unsafe { !lvgl::lv_obj_has_flag(object, HIDDEN) }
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

/// Set the size, the column and the content of a new shortcut tile.
///
/// # Safety
///
/// The caller holds the graphics lock and `button` is live.
unsafe fn fill_tile(
    button: Object,
    shortcut: &ShortcutEntry,
    grid: Grid,
    position: usize,
) -> Result<()> {
    unsafe {
        lvgl::lv_obj_set_style_pad_all(button, grid.pad, DEFAULT);
        let width = grid.tile_width;
        lvgl::lv_obj_set_size(button, width, grid.tile_height);
        lvgl::lv_obj_set_pos(
            button,
            grid.gap + (position % grid.columns) as i32 * (width + grid.gap),
            0,
        );
        lvgl::lv_theme_shadcn_set_variant(
            button,
            lvgl::lv_theme_shadcn_variant_t_LV_THEME_SHADCN_VARIANT_GHOST,
        );
        lvgl::lv_obj_set_style_pad_row(button, grid.pad, DEFAULT);
        if grid.icon == 0 {
            // The theme minimum can be higher than one line.
            lvgl::lv_obj_set_style_min_height(button, 0, DEFAULT);
        } else {
            create_icon(button, shortcut.color, &shortcut.icon, grid.icon)?;
        }
        label(button, &shortcut.name, tile_font(grid.compact))
    }
}

unsafe fn label(parent: Object, text: &str, font: &'static lvgl::lv_font_t) -> Result<()> {
    // SAFETY: the lock is held. LVGL copies the text into its label.
    unsafe {
        let label = checked(lvgl::lv_label_create(parent))?;
        let text = CString::new(text).map_err(Error::NullCharacterInString)?;
        lvgl::lv_label_set_text(label, text.as_ptr());
        lvgl::lv_obj_set_width(label, lvgl::lv_pct(100));
        lvgl::lv_obj_set_height(label, font.line_height);
        lvgl::lv_label_set_long_mode(label, lvgl::lv_label_long_mode_t_LV_LABEL_LONG_MODE_DOTS);
        lvgl::lv_obj_set_style_text_align(
            label,
            lvgl::lv_text_align_t_LV_TEXT_ALIGN_CENTER,
            DEFAULT,
        );
        lvgl::lv_obj_set_style_text_font(label, font, DEFAULT);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaled_positions_cover_the_full_range() {
        assert_eq!(scale(0, 298), 0);
        assert_eq!(scale(FULL, 298), 298);
        assert_eq!(scale(FULL / 2, 298), 149);
        assert_eq!(scale(FULL - 300, 302), 211);
    }

    #[test]
    fn an_empty_strip_gives_its_space_to_the_rows() {
        let grid = super::Grid {
            width: 480,
            height: 250,
            columns: 4,
            rows: 3,
            icon: 40,
            dots: 12,
            tile_width: 100,
            tile_height: 70,
            gap: 4,
            pad: 3,
            compact: false,
            strip: 43,
            bottom: 43,
            pill: 11,
        };
        // Pages height, space under the dots, space over and between rows.
        assert_eq!(grid.rows_layout(true), (250, 43, 7));
        assert_eq!(grid.rows_layout(false), (282, 11, 15));
    }
}
