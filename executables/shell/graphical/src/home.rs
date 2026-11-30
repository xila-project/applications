use alloc::boxed::Box;
use core::ptr::null_mut;

use xila::graphics::{self, input::Key, lvgl};

use crate::{
    desk::Direction,
    error::{Error, Result},
    views,
};

const FOLLOW_PERIOD: u32 = 16;
const HOLD_TIME: u32 = 300;
const SIDEWAYS_BAND: i32 = 12;
const TRACK_WINDOW_DURING_GESTURE: bool = true;
const FOLLOW_DURATION: u32 = 150;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Desk,
    Overview,
    Switch(Direction),
    Open(usize),
    Launch(usize),
    Close,
    CloseWindow(usize),
    Back,
    Move(Key),
    Activate,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Metrics {
    band: i32,
    slop: i32,
    travel: i32,
    sideways: i32,
}

impl Metrics {
    fn new(scale: impl Fn(i32) -> i32) -> Self {
        Self {
            band: scale(24),
            slop: scale(8),
            travel: scale(22),
            sideways: scale(SIDEWAYS_BAND),
        }
    }

    pub(crate) fn pixels(value: i32) -> i32 {
        // SAFETY: the caller holds the graphics lock with a default display.
        unsafe { lvgl::lv_dpx(value) }.max(1)
    }

    pub(crate) fn edge_space() -> i32 {
        Self::pixels(SIDEWAYS_BAND)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GestureTarget {
    Edge,
    Card(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    Up,
    Across,
}

struct Gesture {
    target: GestureTarget,
    start: (i32, i32),
    still: (i32, i32),
    still_since: u32,
    axis: Option<Axis>,
    sent: bool,
    sideways_start: i32,
    overview_distance: i32,
    metrics: Metrics,
}

impl Gesture {
    fn edge(point: (i32, i32), height: i32, now: u32, metrics: Metrics) -> Option<Self> {
        (point.1 >= height - metrics.band && point.1 < height).then(|| {
            let mut gesture = Self::new(GestureTarget::Edge, point, now, metrics);
            gesture.sideways_start = height - metrics.sideways;
            gesture.overview_distance = (height / 3).max(2 * metrics.travel);
            gesture
        })
    }

    fn new(target: GestureTarget, point: (i32, i32), now: u32, metrics: Metrics) -> Self {
        Self {
            target,
            start: point,
            still: point,
            still_since: now,
            axis: None,
            sent: false,
            sideways_start: i32::MAX,
            overview_distance: 0,
            metrics,
        }
    }

    fn displacement(&self, point: (i32, i32)) -> (i32, i32) {
        (point.0 - self.start.0, self.start.1 - point.1)
    }

    fn axis_at(&self, point: (i32, i32)) -> Option<Axis> {
        let (across, up) = self.displacement(point);
        if up >= self.metrics.slop && up >= across.abs() {
            Some(Axis::Up)
        } else if self.start.1 >= self.sideways_start
            && point.1 >= self.sideways_start
            && across.abs() >= self.metrics.slop
            && across.abs() > up.abs()
        {
            Some(Axis::Across)
        } else {
            None
        }
    }

    fn update(&mut self, point: (i32, i32), now: u32) -> bool {
        if (point.0 - self.still.0)
            .abs()
            .max((point.1 - self.still.1).abs())
            >= (self.metrics.slop / 2).max(1)
        {
            self.still = point;
            self.still_since = now;
        }
        if self.axis.is_none() {
            self.axis = self.axis_at(point);
            return self.axis.is_some();
        }
        false
    }

    fn action(&mut self, point: (i32, i32), now: u32, released: bool) -> Option<Action> {
        if self.sent {
            return None;
        }
        let axis = self.axis?;
        let (across, up) = self.displacement(point);
        let action = match (self.target, axis) {
            (GestureTarget::Edge, Axis::Up) if up >= across.abs() && up >= self.metrics.travel => {
                if up >= self.overview_distance || now.wrapping_sub(self.still_since) >= HOLD_TIME {
                    Action::Overview
                } else if released {
                    Action::Desk
                } else {
                    return None;
                }
            }
            (GestureTarget::Edge, Axis::Across)
                if released
                    && across.abs() >= self.metrics.travel
                    && point.1 >= self.sideways_start =>
            {
                Action::Switch(if across < 0 {
                    Direction::Older
                } else {
                    Direction::Newer
                })
            }
            (GestureTarget::Card(window), Axis::Up)
                if released && up >= self.metrics.travel && up >= across.abs() =>
            {
                Action::CloseWindow(window)
            }
            _ => return None,
        };
        self.sent = true;
        Some(action)
    }
}

struct State {
    root: *mut lvgl::lv_obj_t,
    cards: *mut lvgl::lv_obj_t,
    strip: *mut lvgl::lv_obj_t,
    pages: *mut lvgl::lv_obj_t,
    pill: *mut lvgl::lv_obj_t,
    timer: *mut lvgl::lv_timer_t,
    device: *mut lvgl::lv_indev_t,
    ending: bool,
    gesture: Option<Gesture>,
    action: Option<Action>,
}

impl State {
    unsafe fn point(device: *mut lvgl::lv_indev_t) -> (i32, i32) {
        let mut point = lvgl::lv_point_t::default();
        // SAFETY: the input callback or the active gesture owns this live device.
        unsafe { lvgl::lv_indev_get_point(device, &mut point) };
        (point.x, point.y)
    }

    unsafe fn end_press(this: *mut Self, device: *mut lvgl::lv_indev_t) {
        // SAFETY: the lock is held and the callback retains a live device.
        // The reset callback can re-enter this state, so use raw field accesses.
        unsafe {
            let scroll = lvgl::lv_indev_get_scroll_obj(device);
            (*this).ending = true;
            lvgl::lv_indev_reset(device, null_mut());
            (*this).ending = false;
            if !scroll.is_null() {
                lvgl::lv_obj_readjust_scroll(scroll, true);
            }
        }
    }

    unsafe fn start(this: *mut Self, device: *mut lvgl::lv_indev_t, object: *mut lvgl::lv_obj_t) {
        // SAFETY: the input callback supplies live objects under the graphics lock.
        unsafe {
            if (*this).gesture.is_some() {
                return;
            }
            let point = Self::point(device);
            let metrics = Metrics::new(Metrics::pixels);
            let now = lvgl::lv_tick_get();
            let height =
                lvgl::lv_display_get_vertical_resolution(lvgl::lv_indev_get_display(device));
            let cards = (*this).cards;
            let card =
                (!object.is_null() && !cards.is_null() && lvgl::lv_obj_get_parent(object) == cards)
                    .then(|| lvgl::lv_obj_get_user_data(object) as usize)
                    .filter(|identifier| *identifier != 0);
            let application =
                lvgl::lv_obj_has_flag((*this).root, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN);
            let gesture = if let Some(identifier) = card {
                Some(Gesture::new(
                    GestureTarget::Card(identifier),
                    point,
                    now,
                    metrics,
                ))
            } else if application || point.1 >= height - Metrics::edge_space() {
                // Leave horizontal scrolling in shell content to its carousel.
                Gesture::edge(point, height, now, metrics)
            } else {
                None
            };
            if let Some(gesture) = gesture {
                (*this).gesture = Some(gesture);
                (*this).device = device;
                lvgl::lv_timer_reset((*this).timer);
                lvgl::lv_timer_resume((*this).timer);
            }
        }
    }

    unsafe fn sample(this: *mut Self, released: bool) {
        // SAFETY: the lock protects the gesture and the device stays live until
        // release or its delete event. End the borrow before calling LVGL again.
        unsafe {
            let device = (*this).device;
            let point = Self::point(device);
            let now = lvgl::lv_tick_get();
            let Some(gesture) = &mut (*this).gesture else {
                return;
            };
            let claimed = gesture.update(point, now);
            Self::follow_objects(this, gesture, point);
            let action = gesture.action(point, now, released);
            if let Some(action) = action {
                (*this).action = Some(action);
            }
            if claimed {
                Self::end_press(this, device);
                if !released {
                    lvgl::lv_indev_wait_release(device);
                }
            }
            if released {
                Self::restore_objects(this, gesture, action.is_some());
                (*this).gesture = None;
                lvgl::lv_timer_pause((*this).timer);
            }
        }
    }

    unsafe fn follow_objects(this: *mut Self, gesture: &Gesture, point: (i32, i32)) {
        // SAFETY: the graphics lock is held and the gesture targets live shell objects.
        unsafe {
            let (_, up) = gesture.displacement(point);
            let lift = up.max(0).min(Metrics::pixels(48));
            match gesture.target {
                GestureTarget::Edge if gesture.axis == Some(Axis::Up) => {
                    let rest = Metrics::pixels(4);
                    lvgl::lv_obj_set_y((*this).pill, -rest - lift);
                    if TRACK_WINDOW_DURING_GESTURE
                        && lvgl::lv_obj_has_flag(
                            (*this).root,
                            lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN,
                        )
                    {
                        views::show((*this).root, true);
                        if let Some(window) = visible_window((*this).root) {
                            lvgl::lv_obj_set_y(window, -lift);
                        }
                    }
                }
                GestureTarget::Card(identifier) if gesture.axis == Some(Axis::Up) => {
                    if let Some(card) = card_object((*this).cards, identifier) {
                        lvgl::lv_obj_set_y(card, -lift);
                        let opacity = 255 - (lift * 100 / Metrics::pixels(48)).min(100);
                        lvgl::lv_obj_set_style_opa(card, opacity as u8, lvgl::LV_STATE_DEFAULT);
                    }
                }
                _ => {}
            }
        }
    }

    unsafe fn restore_objects(this: *mut Self, gesture: &Gesture, accepted: bool) {
        // SAFETY: the graphics lock is held and the gesture targets live shell objects.
        unsafe {
            if matches!(gesture.target, GestureTarget::Edge) {
                let rest = Metrics::pixels(4);
                animate_y((*this).pill, -rest, FOLLOW_DURATION);
                if let Some(window) = visible_window((*this).root) {
                    if accepted {
                        lvgl::lv_obj_set_y(window, 0);
                    } else {
                        animate_y(window, 0, FOLLOW_DURATION);
                        views::show((*this).root, false);
                    }
                }
            } else if let GestureTarget::Card(identifier) = gesture.target
                && let Some(card) = card_object((*this).cards, identifier)
            {
                if accepted {
                    animate_y(
                        card,
                        -lvgl::lv_obj_get_height((*this).cards),
                        FOLLOW_DURATION,
                    );
                } else {
                    animate_y(card, 0, FOLLOW_DURATION);
                    lvgl::lv_obj_set_style_opa(card, 255, lvgl::LV_STATE_DEFAULT);
                }
            }
        }
    }

    unsafe fn application_owns_focus(
        root: *mut lvgl::lv_obj_t,
        device: *mut lvgl::lv_indev_t,
    ) -> bool {
        // SAFETY: the caller holds the graphics lock. The input and group own
        // the live focus object, and the layout owns the desktop parent.
        unsafe {
            let group = lvgl::lv_indev_get_group(device);
            if group.is_null() {
                return false;
            }
            let mut widget = lvgl::lv_group_get_focused(group);
            if !widget.is_null()
                && lvgl::lv_obj_check_type(widget, &raw const lvgl::lv_textarea_class)
                && lvgl::lv_obj_is_visible(widget)
            {
                return true;
            }
            let windows = lvgl::lv_obj_get_parent(root);
            while !widget.is_null()
                && !lvgl::lv_obj_has_flag(widget, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN)
            {
                let parent = lvgl::lv_obj_get_parent(widget);
                if parent == windows {
                    return graphics::Window::from_raw(widget).is_some();
                }
                widget = parent;
            }
            false
        }
    }

    unsafe extern "C" fn input(event: *mut lvgl::lv_event_t) {
        // SAFETY: registration attaches this state to live devices under the
        // graphics lock. Drop removes the callbacks before freeing the state.
        unsafe {
            let this = lvgl::lv_event_get_user_data(event).cast::<Self>();
            let device = lvgl::lv_event_get_target(event).cast::<lvgl::lv_indev_t>();
            let object = lvgl::lv_event_get_param(event).cast::<lvgl::lv_obj_t>();
            match lvgl::lv_event_get_code(event) {
                lvgl::lv_event_code_t_LV_EVENT_PRESSED => Self::start(this, device, object),
                lvgl::lv_event_code_t_LV_EVENT_RELEASED
                    if device == (*this).device && (*this).gesture.is_some() =>
                {
                    Self::sample(this, true);
                }
                lvgl::lv_event_code_t_LV_EVENT_INDEV_RESET if device == (*this).device => {
                    if (*this).ending && !object.is_null() {
                        (*this).ending = false;
                        lvgl::lv_obj_send_event(
                            object,
                            lvgl::lv_event_code_t_LV_EVENT_PRESS_LOST,
                            device.cast(),
                        );
                    // An edge swipe follows the device across a slide. A
                    // card swipe also needs its pressed card to remain live.
                    } else if (*this).gesture.as_ref().is_some_and(|gesture| {
                        gesture.axis.is_none() && matches!(gesture.target, GestureTarget::Card(_))
                    }) {
                        (*this).gesture = None;
                        lvgl::lv_timer_pause((*this).timer);
                    }
                }
                lvgl::lv_event_code_t_LV_EVENT_DELETE if device == (*this).device => {
                    (*this).gesture = None;
                    (*this).device = null_mut();
                    lvgl::lv_timer_pause((*this).timer);
                }
                lvgl::lv_event_code_t_LV_EVENT_KEY
                    if lvgl::lv_indev_get_state(device)
                        == lvgl::lv_indev_state_t_LV_INDEV_STATE_PRESSED =>
                {
                    let shell = !lvgl::lv_obj_has_flag(
                        (*this).root,
                        lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN,
                    );
                    let key = Key::from(lvgl::lv_indev_get_key(device));
                    if !shell
                        && matches!(key, Key::Home | Key::End | Key::Next | Key::Previous)
                        && Self::application_owns_focus((*this).root, device)
                    {
                        return;
                    }
                    let action = match key {
                        Key::Home => Action::Desk,
                        Key::End => Action::Overview,
                        Key::Next => Action::Switch(Direction::Older),
                        Key::Previous => Action::Switch(Direction::Newer),
                        Key::Delete | Key::Backspace
                            if shell
                                && !lvgl::lv_obj_has_flag(
                                    (*this).cards,
                                    lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN,
                                ) =>
                        {
                            Action::Close
                        }
                        Key::Escape if shell => Action::Back,
                        key @ (Key::Up | Key::Down | Key::Left | Key::Right) if shell => {
                            Action::Move(key)
                        }
                        Key::Enter if shell => Action::Activate,
                        _ => return,
                    };
                    (*this).action = Some(action);
                    lvgl::lv_indev_set_group(device, null_mut());
                    lvgl::lv_indev_wait_release(device);
                }
                _ => {}
            }
        }
    }

    unsafe extern "C" fn follow(timer: *mut lvgl::lv_timer_t) {
        // SAFETY: the live timer owns the state for the duration of this callback.
        unsafe {
            let this = lvgl::lv_timer_get_user_data(timer).cast::<Self>();
            let released = lvgl::lv_indev_get_state((*this).device)
                == lvgl::lv_indev_state_t_LV_INDEV_STATE_RELEASED;
            Self::sample(this, released);
        }
    }

    unsafe extern "C" fn clicked(event: *mut lvgl::lv_event_t) {
        // SAFETY: the registration keeps this state and the views live.
        unsafe {
            let this = lvgl::lv_event_get_user_data(event).cast::<Self>();
            let target = lvgl::lv_event_get_target(event).cast();
            let parent = lvgl::lv_obj_get_parent(target);
            let cards = (*this).cards;
            let strip = (*this).strip;
            let action = if parent == cards {
                crate::views::button_action(crate::views::identifier(target), true)
            } else if parent == strip {
                Action::Open(crate::views::identifier(target))
            } else if !parent.is_null() && lvgl::lv_obj_get_parent(parent) == (*this).pages {
                Action::Launch(crate::views::identifier(target))
            } else if target == cards {
                Action::Desk
            } else {
                return;
            };
            (*this).action = Some(action);
        }
    }
}

pub(crate) struct Home {
    manager: &'static graphics::Manager,
    state: *mut State,
}

impl Home {
    pub(crate) async fn new(
        manager: &'static graphics::Manager,
        root: *mut lvgl::lv_obj_t,
        cards: *mut lvgl::lv_obj_t,
        pages: *mut lvgl::lv_obj_t,
        strip: *mut lvgl::lv_obj_t,
    ) -> Result<Self> {
        graphics::lock!(manager, {
            // SAFETY: the graphics lock covers setup. The shell drops Home
            // before the desk and layout that own its callback targets.
            unsafe {
                let pill = lvgl::lv_obj_create(lvgl::lv_layer_top());
                if pill.is_null() {
                    return Err(Error::FailedToCreateObject);
                }
                lvgl::lv_obj_remove_flag(
                    pill,
                    lvgl::lv_obj_flag_t_LV_OBJ_FLAG_CLICKABLE
                        | lvgl::lv_obj_flag_t_LV_OBJ_FLAG_SCROLLABLE,
                );
                lvgl::lv_obj_set_size(pill, lvgl::lv_pct(25), Metrics::pixels(5));
                lvgl::lv_obj_set_style_radius(
                    pill,
                    lvgl::LV_RADIUS_CIRCLE as i32,
                    lvgl::LV_STATE_DEFAULT,
                );
                lvgl::lv_obj_set_style_border_width(pill, 0, lvgl::LV_STATE_DEFAULT);
                if let Some(color) = graphics::theme::get_palette_color(
                    pill,
                    graphics::theme::PaletteColor::Foreground,
                ) {
                    lvgl::lv_obj_set_style_bg_color(
                        pill,
                        color.into_lvgl_color(),
                        lvgl::LV_STATE_DEFAULT,
                    );
                }
                lvgl::lv_obj_set_style_bg_opa(pill, 145, lvgl::LV_STATE_DEFAULT);
                lvgl::lv_obj_align(
                    pill,
                    lvgl::lv_align_t_LV_ALIGN_BOTTOM_MID,
                    0,
                    -Metrics::pixels(4),
                );

                let timer = lvgl::lv_timer_create(Some(State::follow), FOLLOW_PERIOD, null_mut());
                if timer.is_null() {
                    lvgl::lv_obj_delete(pill);
                    return Err(Error::FailedToCreateObject);
                }
                lvgl::lv_timer_pause(timer);
                let state = Box::into_raw(Box::new(State {
                    root,
                    cards,
                    strip,
                    pages,
                    pill,
                    timer,
                    device: null_mut(),
                    ending: false,
                    gesture: None,
                    action: None,
                }));
                lvgl::lv_timer_set_user_data(timer, state.cast());
                lvgl::lv_obj_add_event_cb(
                    root,
                    Some(State::clicked),
                    lvgl::lv_event_code_t_LV_EVENT_CLICKED,
                    state.cast(),
                );
                for_each_device(|device| {
                    let codes: &[_] = match lvgl::lv_indev_get_type(device) {
                        lvgl::lv_indev_type_t_LV_INDEV_TYPE_POINTER => &[
                            lvgl::lv_event_code_t_LV_EVENT_PRESSED,
                            lvgl::lv_event_code_t_LV_EVENT_RELEASED,
                            lvgl::lv_event_code_t_LV_EVENT_INDEV_RESET,
                            lvgl::lv_event_code_t_LV_EVENT_DELETE,
                        ],
                        lvgl::lv_indev_type_t_LV_INDEV_TYPE_KEYPAD => {
                            &[lvgl::lv_event_code_t_LV_EVENT_KEY]
                        }
                        _ => &[],
                    };
                    for &code in codes {
                        lvgl::lv_indev_add_event_cb(device, Some(State::input), code, state.cast());
                    }
                });

                Ok(Self { manager, state })
            }
        })
    }

    pub(crate) fn take_action(&mut self, _: &mut graphics::GraphicsGuard<'_>) -> Option<Action> {
        // SAFETY: the guard excludes every callback that can write to the state.
        unsafe { (*self.state).action.take() }
    }

    #[cfg(test)]
    pub(crate) fn pill_object(&self) -> *mut lvgl::lv_obj_t {
        // SAFETY: the field is immutable for the lifetime of Home.
        unsafe { (*self.state).pill }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = self.manager.lock_function_sync(|| {
            // SAFETY: the lock excludes the callbacks. Their targets are live
            // until after Home drops. Remove the callbacks before freeing state.
            unsafe {
                for_each_device(|device| {
                    lvgl::lv_indev_remove_event_cb_with_user_data(
                        device,
                        Some(State::input),
                        self.state.cast(),
                    );
                });
                let state = Box::from_raw(self.state);
                lvgl::lv_obj_remove_event_cb_with_user_data(
                    state.root,
                    Some(State::clicked),
                    self.state.cast(),
                );
                lvgl::lv_timer_delete(state.timer);
                lvgl::lv_obj_delete(state.pill);
            }
            Ok(())
        });
    }
}

unsafe fn for_each_device(mut visit: impl FnMut(*mut lvgl::lv_indev_t)) {
    // SAFETY: the caller holds the graphics lock and visit keeps each device alive.
    unsafe {
        let mut device = lvgl::lv_indev_get_next(null_mut());
        while !device.is_null() {
            visit(device);
            device = lvgl::lv_indev_get_next(device);
        }
    }
}

unsafe fn visible_window(root: *mut lvgl::lv_obj_t) -> Option<*mut lvgl::lv_obj_t> {
    // SAFETY: the caller holds the graphics lock and root belongs to the shell.
    unsafe {
        let parent = lvgl::lv_obj_get_parent(root);
        (0..lvgl::lv_obj_get_child_count(parent) as i32)
            .map(|index| lvgl::lv_obj_get_child(parent, index))
            .find(|&object| {
                xila::graphics::Window::from_raw(object).is_some()
                    && lvgl::lv_obj_is_visible(object)
            })
    }
}

unsafe fn card_object(
    cards: *mut lvgl::lv_obj_t,
    identifier: usize,
) -> Option<*mut lvgl::lv_obj_t> {
    // SAFETY: the caller holds the graphics lock and cards owns its children.
    unsafe {
        (0..lvgl::lv_obj_get_child_count(cards) as i32)
            .map(|index| lvgl::lv_obj_get_child(cards, index))
            .find(|&card| lvgl::lv_obj_get_user_data(card) as usize == identifier)
    }
}

unsafe extern "C" fn set_object_y(object: *mut core::ffi::c_void, value: i32) {
    // SAFETY: LVGL runs this callback while the object is live.
    unsafe { lvgl::lv_obj_set_y(object.cast(), value) };
}

unsafe fn animate_y(object: *mut lvgl::lv_obj_t, end: i32, duration: u32) {
    // SAFETY: the caller holds the graphics lock and object is live.
    unsafe {
        let mut animation = lvgl::lv_anim_t::default();
        lvgl::lv_anim_init(&mut animation);
        lvgl::lv_anim_set_var(&mut animation, object.cast());
        lvgl::lv_anim_set_exec_cb(&mut animation, Some(set_object_y));
        lvgl::lv_anim_set_values(&mut animation, lvgl::lv_obj_get_y(object), end);
        lvgl::lv_anim_set_duration(&mut animation, duration);
        if lvgl::lv_anim_start(&animation).is_null() {
            lvgl::lv_obj_set_y(object, end);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_gestures_scale_and_pass_taps_and_outside_presses() {
        for scale in [1, 2, 3] {
            let metrics = Metrics::new(|value| value * scale);
            let height = 120 * scale;
            for x in [0, 80 * scale, 159 * scale] {
                assert!(
                    Gesture::edge((x, height - metrics.band - 1), height, 0, metrics).is_none()
                );
                let start = (x, height - metrics.band);
                let mut tap = Gesture::edge(start, height, 0, metrics).unwrap();
                assert!(!tap.update(start, 350));
                assert_eq!(tap.action(start, 350, true), None);
                let mut downward = Gesture::edge(start, height, 0, metrics).unwrap();
                assert!(!downward.update((x, start.1 + 20 * scale), 10));
            }
            for (dx, dy, action) in [
                (0, -22, Action::Desk),
                (0, -55, Action::Overview),
                (-22, 0, Action::Switch(Direction::Older)),
                (22, 0, Action::Switch(Direction::Newer)),
            ] {
                let start = (80 * scale, height - 1);
                let point = (start.0 + dx * scale, start.1 + dy * scale);
                let mut gesture = Gesture::edge(start, height, 0, metrics).unwrap();
                assert!(gesture.update(point, 10));
                assert_eq!(gesture.action(point, 10, true), Some(action));
            }
        }
    }

    #[test]
    fn sideways_strokes_above_the_inner_strip_stay_with_the_application() {
        let metrics = Metrics::new(|value| value);
        let mut gesture = Gesture::edge((70, 103), 120, 0, metrics).unwrap();
        assert!(!gesture.update((30, 103), 10));
        assert_eq!(gesture.action((30, 103), 10, true), None);
    }

    #[test]
    fn a_normal_swipe_on_a_tall_display_opens_the_desk() {
        let metrics = Metrics::new(|value| value);
        let mut gesture = Gesture::edge((50, 479), 480, 0, metrics).unwrap();
        assert!(gesture.update((50, 411), 20));
        assert_eq!(gesture.action((50, 411), 20, true), Some(Action::Desk));
    }

    #[test]
    fn overview_requires_the_finger_to_stop_after_swiping() {
        let metrics = Metrics::new(|value| value);
        let mut gesture = Gesture::edge((50, 119), 120, 0, metrics).unwrap();
        assert!(gesture.update((50, 96), 100));
        assert_eq!(gesture.action((50, 96), 399, false), None);
        assert!(!gesture.update((50, 91), 399));
        assert_eq!(gesture.action((50, 91), 698, false), None);
        assert_eq!(gesture.action((50, 91), 699, false), Some(Action::Overview));
        assert_eq!(gesture.action((50, 91), 701, true), None);
    }

    #[test]
    fn card_swipe_closes_only_after_an_upward_release() {
        let metrics = Metrics::new(|value| value);
        let mut card = Gesture::new(GestureTarget::Card(42), (50, 50), 0, metrics);
        assert!(!card.update((20, 46), 10));
        assert_eq!(card.action((20, 46), 10, true), None);
        assert!(card.update((50, 28), 20));
        assert_eq!(card.action((50, 28), 500, false), None);
        assert_eq!(
            card.action((50, 28), 500, true),
            Some(Action::CloseWindow(42))
        );
    }
}
