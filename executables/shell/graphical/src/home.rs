use alloc::boxed::Box;
use core::{ffi::CStr, ptr::null_mut};

use xila::graphics::{self, input::Key, lvgl};

use crate::{
    desk::Direction,
    error::{Error, Result},
    views::{self, FULL, Panels, View},
};

/// Sample the finger at the display refresh period, never faster: each
/// sample can move the window and redraw the full screen.
const FOLLOW_PERIOD: u32 = lvgl::LV_DEF_REFR_PERIOD;
const HOLD_TIME: u32 = 300;
const SIDEWAYS_BAND: i32 = 12;
/// Move the window and the overview with the finger. Each sample then
/// redraws the full screen. Set it to false for displays that cannot redraw
/// the full screen at the refresh period: the window and the overview then
/// move only on release, and only the pill and the cards follow the finger.
pub(crate) const TRACK_PANELS_DURING_GESTURE: bool = true;
/// The lift, in thousandths of the height, past which a release opens the desk.
const LIFT_RELEASE: i32 = 250;
/// The pull, in thousandths of the height, that a release must pass to change panels.
const PULL_RELEASE: i32 = 300;
/// The lift, in thousandths of the height, before a hold starts the overview.
const HOLD_LIFT: i32 = 120;
/// How far the overview rises, in thousandths of the height, during a hold.
const HOLD_HINT: i32 = 220;
/// A release faster than this, in density-independent pixels per second, is a flick.
const FLICK_SPEED: i32 = 600;
/// The upward card distance, in density-independent pixels, that closes a window.
const CARD_CLOSE: i32 = 70;
/// The finger speed is measured over at least this time, in milliseconds.
const SPEED_WINDOW: u32 = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Desk,
    /// Toggle the overview (End key).
    Overview,
    /// Show the overview after a gesture.
    ShowOverview,
    Switch(Direction),
    Open(usize),
    Launch(usize),
    CloseWindow(usize),
    Back,
    Move(Key),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Metrics {
    band: i32,
    slop: i32,
    travel: i32,
    sideways: i32,
    flick: i32,
    card_close: i32,
}

impl Metrics {
    fn new(scale: impl Fn(i32) -> i32) -> Self {
        Self {
            band: scale(24),
            slop: scale(8),
            travel: scale(22),
            sideways: scale(SIDEWAYS_BAND),
            flick: scale(FLICK_SPEED),
            card_close: scale(CARD_CLOSE),
        }
    }

    /// Convert design pixels to display pixels. The design uses pixels of
    /// a display at the default density of 130 dots per inch, like the
    /// approved mockup and the old drawer at 480 by 320 pixels.
    pub(crate) fn pixels(value: i32) -> i32 {
        // SAFETY: the caller holds the graphics lock with a default display.
        let density = unsafe { lvgl::lv_display_get_dpi(null_mut()) };
        let base = lvgl::LV_DPI_DEF as i32;
        ((value * density + base / 2) / base).max(1)
    }
}

/// The panel that a release shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Panel {
    Application,
    Desk,
    Overview,
}

/// Where a window lift ends. `up` is the finger distance and `speed` the
/// upward finger speed in pixels per second.
fn lift_release(up: i32, height: i32, speed: i32, hold: bool, metrics: &Metrics) -> Panel {
    if hold {
        Panel::Overview
    } else if speed <= -metrics.flick {
        Panel::Application
    } else if up * FULL > height * LIFT_RELEASE || (speed >= metrics.flick && up >= metrics.travel)
    {
        Panel::Desk
    } else {
        Panel::Application
    }
}

/// Whether a pull of the overview ends on the overview. `pull` is in
/// thousandths of the height.
fn pull_release(from_overview: bool, pull: i32, speed: i32, metrics: &Metrics) -> bool {
    if speed >= metrics.flick {
        true
    } else if speed <= -metrics.flick {
        false
    } else if from_overview {
        FULL - pull <= PULL_RELEASE
    } else {
        pull > PULL_RELEASE
    }
}

/// Whether a card of `height` pixels released `up` pixels above its place
/// closes its window. On small displays, half the card height is enough.
fn card_release(up: i32, height: i32, speed: i32, metrics: &Metrics) -> bool {
    if speed <= -metrics.flick {
        false
    } else {
        up > metrics.card_close.min(height / 2) || (speed >= metrics.flick && up >= metrics.travel)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GestureTarget {
    /// A swipe from the bottom edge of an application.
    Edge,
    /// A vertical drag on the desk or the overview.
    Panel,
    Card(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    Vertical,
    Across,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Claim {
    Waiting,
    Claimed,
    /// The movement belongs to LVGL, for example a carousel scroll.
    Abandoned,
}

struct Gesture {
    target: GestureTarget,
    start: (i32, i32),
    still: (i32, i32),
    still_since: u32,
    axis: Option<Axis>,
    sent: bool,
    hold: bool,
    sideways_start: i32,
    /// The pull when the gesture started, in thousandths of the height.
    base: i32,
    anchor: (i32, u32),
    speed: i32,
    /// The press started on the home indicator of an application.
    indicator: bool,
    metrics: Metrics,
}

impl Gesture {
    fn edge(point: (i32, i32), height: i32, now: u32, metrics: Metrics) -> Option<Self> {
        (point.1 >= height - metrics.band && point.1 < height)
            .then(|| Self::new(GestureTarget::Edge, point, height, now, metrics))
    }

    fn new(
        target: GestureTarget,
        point: (i32, i32),
        height: i32,
        now: u32,
        metrics: Metrics,
    ) -> Self {
        Self {
            target,
            start: point,
            still: point,
            still_since: now,
            axis: None,
            sent: false,
            hold: false,
            sideways_start: if point.1 >= height - metrics.sideways {
                height - metrics.sideways
            } else {
                i32::MAX
            },
            base: 0,
            anchor: (0, now),
            speed: 0,
            indicator: false,
            metrics,
        }
    }

    fn displacement(&self, point: (i32, i32)) -> (i32, i32) {
        (point.0 - self.start.0, self.start.1 - point.1)
    }

    fn axis_at(&self, point: (i32, i32)) -> Option<Axis> {
        let (across, up) = self.displacement(point);
        let slop = self.metrics.slop;
        if self.start.1 >= self.sideways_start
            && point.1 >= self.sideways_start
            && across.abs() >= slop
            && across.abs() > up.abs()
        {
            return Some(Axis::Across);
        }
        match self.target {
            GestureTarget::Edge => (up >= slop && up >= across.abs()).then_some(Axis::Vertical),
            GestureTarget::Panel | GestureTarget::Card(_) => {
                if up.abs() >= slop && up.abs() >= across.abs() {
                    Some(Axis::Vertical)
                } else if across.abs() >= slop {
                    Some(Axis::Across)
                } else {
                    None
                }
            }
        }
    }

    fn update(&mut self, point: (i32, i32), now: u32) -> Claim {
        if (point.0 - self.still.0)
            .abs()
            .max((point.1 - self.still.1).abs())
            >= (self.metrics.slop / 2).max(1)
        {
            self.still = point;
            self.still_since = now;
        }
        let (_, up) = self.displacement(point);
        let elapsed = now.wrapping_sub(self.anchor.1);
        if elapsed >= SPEED_WINDOW {
            self.speed = (up - self.anchor.0) * 1000 / elapsed as i32;
            self.anchor = (up, now);
        }
        if self.axis.is_some() {
            return Claim::Waiting;
        }
        self.axis = self.axis_at(point);
        match (self.target, self.axis) {
            (_, None) => Claim::Waiting,
            (GestureTarget::Panel | GestureTarget::Card(_), Some(Axis::Across))
                if self.start.1 < self.sideways_start =>
            {
                Claim::Abandoned
            }
            (GestureTarget::Card(_), Some(Axis::Vertical)) if up < 0 => {
                // A downward drag on a card returns to the desk.
                self.target = GestureTarget::Panel;
                self.base = FULL;
                Claim::Claimed
            }
            _ => Claim::Claimed,
        }
    }

    /// Whether the finger held still long enough, after a lift of `up`
    /// pixels, to show the overview.
    fn holds(&self, up: i32, height: i32, now: u32) -> bool {
        up * FULL >= height * HOLD_LIFT && now.wrapping_sub(self.still_since) >= HOLD_TIME
    }

    /// A tap or click on the home indicator shows the desk.
    fn tap(&self, point: (i32, i32)) -> Option<Action> {
        let (across, up) = self.displacement(point);
        (self.indicator && across.abs().max(up.abs()) < self.metrics.slop).then_some(Action::Desk)
    }

    fn switch(&self, point: (i32, i32)) -> Option<Action> {
        let (across, _) = self.displacement(point);
        (across.abs() >= self.metrics.travel && point.1 >= self.sideways_start).then_some(
            Action::Switch(if across < 0 {
                Direction::Older
            } else {
                Direction::Newer
            }),
        )
    }
}

struct State {
    panels: *mut Panels,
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

    unsafe fn stop(this: *mut Self) {
        // SAFETY: the lock is held and the timer belongs to the state.
        unsafe {
            (*this).gesture = None;
            lvgl::lv_timer_pause((*this).timer);
        }
    }

    unsafe fn start(this: *mut Self, device: *mut lvgl::lv_indev_t, object: *mut lvgl::lv_obj_t) {
        // SAFETY: the input callback supplies live objects under the graphics lock.
        unsafe {
            if (*this).gesture.is_some() {
                return;
            }
            let panels = &mut *(*this).panels;
            panels.cancel = false;
            let point = Self::point(device);
            let metrics = Metrics::new(Metrics::pixels);
            let now = lvgl::lv_tick_get();
            let height =
                lvgl::lv_display_get_vertical_resolution(lvgl::lv_indev_get_display(device));
            let card = (!object.is_null() && lvgl::lv_obj_get_parent(object) == panels.cards)
                .then(|| views::identifier(object))
                .filter(|&identifier| identifier != 0);
            let gesture = if panels.view == View::Application {
                Gesture::edge(point, height, now, metrics).map(|mut gesture| {
                    gesture.indicator = panels.indicator_pressed(object, point.0);
                    gesture
                })
            } else if let Some(identifier) = card.filter(|_| panels.pull == FULL) {
                Some(Gesture::new(
                    GestureTarget::Card(identifier),
                    point,
                    height,
                    now,
                    metrics,
                ))
            } else {
                let mut gesture = Gesture::new(GestureTarget::Panel, point, height, now, metrics);
                gesture.base = panels.pull;
                Some(gesture)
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
            if core::mem::take(&mut (*(*this).panels).cancel) {
                Self::stop(this);
                return;
            }
            let claim = gesture.update(point, now);
            if claim == Claim::Abandoned {
                Self::stop(this);
                return;
            }
            if claim == Claim::Claimed {
                Self::claim((*this).panels, gesture);
            }
            if gesture.axis == Some(Axis::Vertical) {
                Self::follow((*this).panels, gesture, point, now);
            }
            if released && !gesture.sent {
                gesture.sent = true;
                // The first accepted action stays until the desk takes it.
                if (*this).action.is_some() {
                    Self::discard((*this).panels, gesture);
                } else {
                    (*this).action = Self::release((*this).panels, gesture, point);
                }
            }
            if claim == Claim::Claimed {
                Self::end_press(this, device);
                if !released {
                    lvgl::lv_indev_wait_release(device);
                }
            }
            if released {
                Self::stop(this);
            }
        }
    }

    unsafe fn claim(panels: *mut Panels, gesture: &Gesture) {
        // SAFETY: the graphics lock is held and the panels are live.
        unsafe {
            let panels = &mut *panels;
            match (gesture.target, gesture.axis) {
                (GestureTarget::Edge, Some(Axis::Vertical)) => {
                    panels.stop();
                    panels.window = visible_window(panels.root).unwrap_or(null_mut());
                }
                (GestureTarget::Panel, Some(Axis::Vertical)) => {
                    lvgl::lv_anim_delete((&raw mut panels.pull).cast(), None);
                }
                _ => {}
            }
        }
    }

    unsafe fn follow(panels: *mut Panels, gesture: &mut Gesture, point: (i32, i32), now: u32) {
        // SAFETY: the graphics lock is held and the gesture targets live shell objects.
        unsafe {
            let panels = &mut *panels;
            let (_, up) = gesture.displacement(point);
            let height = panels.height();
            match gesture.target {
                GestureTarget::Edge => {
                    let up = up.clamp(0, height);
                    if TRACK_PANELS_DURING_GESTURE {
                        panels.lift = up * FULL / height;
                    } else {
                        panels.hint = up;
                    }
                    if !gesture.hold && gesture.holds(up, height, now) {
                        gesture.hold = true;
                        if TRACK_PANELS_DURING_GESTURE {
                            panels.animate(None, Some(HOLD_HINT));
                        }
                    }
                    panels.place();
                }
                GestureTarget::Panel if TRACK_PANELS_DURING_GESTURE => {
                    panels.pull = gesture.base + up * FULL / height;
                    panels.place();
                }
                GestureTarget::Panel => {}
                GestureTarget::Card(identifier) => {
                    if let Some(card) = card_object(panels.cards, identifier) {
                        views::set_card_offset(card, -up.max(0));
                    }
                }
            }
        }
    }

    /// Move what a gesture dragged back, without its action.
    unsafe fn discard(panels: *mut Panels, gesture: &Gesture) {
        // SAFETY: the graphics lock is held and the gesture targets live shell objects.
        unsafe {
            let panels = &mut *panels;
            match (gesture.target, gesture.axis) {
                (GestureTarget::Card(identifier), Some(Axis::Vertical)) => {
                    if let Some(card) = card_object(panels.cards, identifier) {
                        views::release_card(card, false);
                    }
                }
                (_, Some(Axis::Vertical)) => {
                    panels.hint = 0;
                    let (lift, pull) = panels.view.positions();
                    panels.animate(Some(lift), Some(pull));
                }
                _ => {}
            }
        }
    }

    unsafe fn release(panels: *mut Panels, gesture: &Gesture, point: (i32, i32)) -> Option<Action> {
        // SAFETY: the graphics lock is held and the gesture targets live shell objects.
        unsafe {
            let panels = &mut *panels;
            let (_, up) = gesture.displacement(point);
            let height = panels.height();
            let metrics = &gesture.metrics;
            let Some(axis) = gesture.axis else {
                return gesture.tap(point);
            };
            match (gesture.target, axis) {
                (GestureTarget::Edge, Axis::Vertical) => {
                    panels.hint = 0;
                    match lift_release(up, height, gesture.speed, gesture.hold, metrics) {
                        Panel::Application => {
                            panels.animate(Some(0), Some(0));
                            None
                        }
                        Panel::Desk => {
                            panels.animate(Some(FULL), Some(0));
                            Some(Action::Desk)
                        }
                        Panel::Overview => {
                            panels.animate(Some(FULL), Some(FULL));
                            Some(Action::ShowOverview)
                        }
                    }
                }
                (GestureTarget::Panel, Axis::Vertical) => {
                    let from_overview = gesture.base >= FULL / 2;
                    let pull = (gesture.base + up * FULL / height).clamp(0, FULL);
                    let overview = pull_release(from_overview, pull, gesture.speed, metrics);
                    panels.animate(None, Some(if overview { FULL } else { 0 }));
                    (overview != from_overview).then_some(if overview {
                        Action::ShowOverview
                    } else {
                        Action::Desk
                    })
                }
                (GestureTarget::Card(identifier), Axis::Vertical) => {
                    let card = card_object(panels.cards, identifier)?;
                    let close =
                        card_release(up, lvgl::lv_obj_get_height(card), gesture.speed, metrics);
                    views::release_card(card, close);
                    close.then_some(Action::CloseWindow(identifier))
                }
                (_, Axis::Across) => gesture.switch(point),
            }
        }
    }

    /// The visible text input that has the focus of the device, or null.
    unsafe fn focused_text_input(device: *mut lvgl::lv_indev_t) -> *mut lvgl::lv_obj_t {
        // SAFETY: the caller holds the graphics lock. The input and group own
        // the live focus object.
        unsafe {
            let group = lvgl::lv_indev_get_group(device);
            if group.is_null() {
                return null_mut();
            }
            let widget = lvgl::lv_group_get_focused(group);
            if !widget.is_null()
                && lvgl::lv_obj_check_type(widget, &raw const lvgl::lv_textarea_class)
                && lvgl::lv_obj_is_visible(widget)
            {
                widget
            } else {
                null_mut()
            }
        }
    }

    /// True when the application has the key that moves the cursor of its
    /// focused text input, because the key still changes the cursor.
    ///
    /// Home goes to the start of the text and End to its end, so a press at
    /// that position changes nothing. The shell then takes the key. This keeps
    /// a way out of an application that has a text input with the focus.
    unsafe fn text_input_uses(device: *mut lvgl::lv_indev_t, key: Key) -> bool {
        // SAFETY: the caller holds the graphics lock.
        unsafe {
            let input = Self::focused_text_input(device);
            if input.is_null() {
                return false;
            }
            let cursor = lvgl::lv_textarea_get_cursor_pos(input) as usize;
            match key {
                Key::Home => cursor > 0,
                Key::End => {
                    let text = CStr::from_ptr(lvgl::lv_textarea_get_text(input)).to_bytes();
                    // The cursor counts characters, not bytes. Skip the
                    // continuation bytes of UTF-8 sequences.
                    let length = text.iter().filter(|byte| **byte & 0xC0 != 0x80).count();
                    cursor < length
                }
                _ => false,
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
            if !Self::focused_text_input(device).is_null() {
                return true;
            }
            let group = lvgl::lv_indev_get_group(device);
            if group.is_null() {
                return false;
            }
            let windows = lvgl::lv_obj_get_parent(root);
            let mut widget = lvgl::lv_group_get_focused(group);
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
                    // gesture on the shell needs its pressed object to remain live.
                    } else if (*this).gesture.as_ref().is_some_and(|gesture| {
                        gesture.axis.is_none() && gesture.target != GestureTarget::Edge
                    }) {
                        Self::stop(this);
                    }
                }
                lvgl::lv_event_code_t_LV_EVENT_DELETE if device == (*this).device => {
                    Self::stop(this);
                    (*this).device = null_mut();
                }
                lvgl::lv_event_code_t_LV_EVENT_KEY
                    if lvgl::lv_indev_get_state(device)
                        == lvgl::lv_indev_state_t_LV_INDEV_STATE_PRESSED =>
                {
                    let panels = &*(*this).panels;
                    // LVGL sends this event before it reads the group of the
                    // device. Take no key while a Core modal owns the keypad:
                    // the modal needs Escape, Enter and the arrow keys.
                    if !panels.owns_keypad(lvgl::lv_indev_get_group(device)) {
                        return;
                    }
                    let shell = panels.view != View::Application;
                    let key = Key::from(lvgl::lv_indev_get_key(device));
                    if !shell
                        && match key {
                            Key::Home | Key::End => Self::text_input_uses(device, key),
                            Key::Next | Key::Previous => {
                                Self::application_owns_focus(panels.root, device)
                            }
                            _ => false,
                        }
                    {
                        return;
                    }
                    let action = match key {
                        Key::Home => Some(Action::Desk),
                        Key::End => Some(Action::Overview),
                        Key::Next => Some(Action::Switch(Direction::Older)),
                        Key::Previous => Some(Action::Switch(Direction::Newer)),
                        // Take the target now: a later click can move the focus.
                        Key::Delete | Key::Backspace if shell && panels.pull == FULL => {
                            panels.focused_card().map(Action::CloseWindow)
                        }
                        Key::Escape if shell => Some(Action::Back),
                        key @ (Key::Up | Key::Down | Key::Left | Key::Right) if shell => {
                            Some(Action::Move(key))
                        }
                        Key::Enter if shell => panels.focused_action(),
                        _ => return,
                    };
                    (*this).action = (*this).action.or(action);
                    lvgl::lv_indev_set_group(device, null_mut());
                    lvgl::lv_indev_wait_release(device);
                }
                _ => {}
            }
        }
    }

    unsafe extern "C" fn follow_timer(timer: *mut lvgl::lv_timer_t) {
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
            let panels = &*(*this).panels;
            let target = lvgl::lv_event_get_target(event).cast();
            let parent = lvgl::lv_obj_get_parent(target);
            let action = if parent == panels.cards || parent == panels.strip {
                Action::Open(views::identifier(target))
            } else if !parent.is_null() && lvgl::lv_obj_get_parent(parent) == panels.pages {
                Action::Launch(views::identifier(target))
            } else if target == panels.cards {
                Action::Desk
            } else {
                return;
            };
            (*this).action.get_or_insert(action);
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
        panels: *mut Panels,
    ) -> Result<Self> {
        graphics::lock!(manager, {
            // SAFETY: the graphics lock covers setup. The shell drops Home
            // before the desk that owns the panels and the callback targets.
            unsafe {
                let timer =
                    lvgl::lv_timer_create(Some(State::follow_timer), FOLLOW_PERIOD, null_mut());
                if timer.is_null() {
                    return Err(Error::FailedToCreateObject);
                }
                lvgl::lv_timer_pause(timer);
                let state = Box::into_raw(Box::new(State {
                    panels,
                    timer,
                    device: null_mut(),
                    ending: false,
                    gesture: None,
                    action: None,
                }));
                lvgl::lv_timer_set_user_data(timer, state.cast());
                lvgl::lv_obj_add_event_cb(
                    (*panels).root,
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
                    (*state.panels).root,
                    Some(State::clicked),
                    self.state.cast(),
                );
                lvgl::lv_timer_delete(state.timer);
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
            .rev()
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
            .find(|&card| views::identifier(card) == identifier)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metrics(scale: i32) -> Metrics {
        Metrics::new(|value| value * scale)
    }

    fn claim(gesture: &mut Gesture, point: (i32, i32), now: u32) -> Claim {
        gesture.update(point, now)
    }

    #[test]
    fn edge_gestures_scale_and_pass_taps_and_outside_presses() {
        for scale in [1, 2, 3] {
            let metrics = metrics(scale);
            let height = 120 * scale;
            for x in [0, 80 * scale, 159 * scale] {
                assert!(
                    Gesture::edge((x, height - metrics.band - 1), height, 0, metrics).is_none()
                );
                let start = (x, height - metrics.band);
                let mut tap = Gesture::edge(start, height, 0, metrics).unwrap();
                assert_eq!(claim(&mut tap, start, 350), Claim::Waiting);
                let mut downward = Gesture::edge(start, height, 0, metrics).unwrap();
                assert_eq!(
                    claim(&mut downward, (x, start.1 + 20 * scale), 10),
                    Claim::Waiting
                );
            }
            for (dx, dy, axis, action) in [
                (0, -22, Axis::Vertical, None),
                (-22, 0, Axis::Across, Some(Action::Switch(Direction::Older))),
                (22, 0, Axis::Across, Some(Action::Switch(Direction::Newer))),
            ] {
                let start = (80 * scale, height - 1);
                let point = (start.0 + dx * scale, start.1 + dy * scale);
                let mut gesture = Gesture::edge(start, height, 0, metrics).unwrap();
                assert_eq!(claim(&mut gesture, point, 10), Claim::Claimed);
                assert_eq!(gesture.axis, Some(axis));
                if axis == Axis::Across {
                    assert_eq!(gesture.switch(point), action);
                }
            }
        }
    }

    #[test]
    fn only_a_tap_on_the_home_indicator_shows_the_desk() {
        let metrics = metrics(1);
        let start = (80, 115);
        let mut gesture = Gesture::edge(start, 120, 0, metrics).unwrap();
        assert_eq!(gesture.tap(start), None);
        gesture.indicator = true;
        assert_eq!(gesture.tap((87, 119)), Some(Action::Desk));
        // A movement that no gesture claims is not a tap.
        assert_eq!(gesture.tap((88, 115)), None);
        assert_eq!(gesture.tap((80, 107)), None);
    }

    #[test]
    fn sideways_strokes_above_the_inner_strip_stay_with_the_application() {
        let metrics = metrics(1);
        let mut gesture = Gesture::edge((70, 103), 120, 0, metrics).unwrap();
        assert_eq!(claim(&mut gesture, (30, 103), 10), Claim::Waiting);
        assert_eq!(gesture.axis, None);
    }

    #[test]
    fn a_lift_opens_the_desk_past_a_quarter_of_the_height_or_on_a_flick() {
        let metrics = metrics(1);
        let height = 298;
        assert_eq!(
            lift_release(74, height, 0, false, &metrics),
            Panel::Application
        );
        assert_eq!(lift_release(75, height, 0, false, &metrics), Panel::Desk);
        assert_eq!(lift_release(298, height, 0, false, &metrics), Panel::Desk);
        // A flick opens the desk after a short distance.
        assert_eq!(lift_release(30, height, 600, false, &metrics), Panel::Desk);
        assert_eq!(
            lift_release(30, height, 599, false, &metrics),
            Panel::Application
        );
        assert_eq!(
            lift_release(10, height, 900, false, &metrics),
            Panel::Application
        );
        // A downward flick returns to the application.
        assert_eq!(
            lift_release(200, height, -600, false, &metrics),
            Panel::Application
        );
        // A hold goes to the overview.
        assert_eq!(lift_release(40, height, 0, true, &metrics), Panel::Overview);
    }

    #[test]
    fn holding_still_after_a_lift_starts_the_overview() {
        let metrics = metrics(1);
        let height = 298;
        let mut gesture = Gesture::edge((50, 319), 320, 0, metrics).unwrap();
        assert_eq!(claim(&mut gesture, (50, 260), 100), Claim::Claimed);
        // The finger stopped at 100 milliseconds.
        assert!(!gesture.holds(59, height, 399));
        assert!(gesture.holds(59, height, 400));
        // A lift under 12 % of the height does not hold.
        assert!(!gesture.holds(35, height, 1000));
        // A movement restarts the hold time.
        assert_eq!(claim(&mut gesture, (50, 250), 399), Claim::Waiting);
        assert!(!gesture.holds(69, height, 698));
        assert!(gesture.holds(69, height, 699));
    }

    #[test]
    fn a_pull_changes_panels_past_thirty_percent_or_on_a_flick() {
        let metrics = metrics(1);
        assert!(!pull_release(false, 300, 0, &metrics));
        assert!(pull_release(false, 301, 0, &metrics));
        assert!(pull_release(false, 50, 600, &metrics));
        assert!(!pull_release(false, 500, -600, &metrics));
        assert!(pull_release(true, 700, 0, &metrics));
        assert!(!pull_release(true, 699, 0, &metrics));
        assert!(!pull_release(true, 950, -600, &metrics));
        assert!(pull_release(true, 400, 600, &metrics));
    }

    #[test]
    fn panel_gestures_claim_vertical_drags_and_leave_sideways_drags_to_the_carousel() {
        let metrics = metrics(1);
        let mut up = Gesture::new(GestureTarget::Panel, (100, 100), 320, 0, metrics);
        assert_eq!(claim(&mut up, (102, 92), 10), Claim::Claimed);
        assert_eq!(up.axis, Some(Axis::Vertical));
        let mut down = Gesture::new(GestureTarget::Panel, (100, 100), 320, 0, metrics);
        assert_eq!(claim(&mut down, (100, 108), 10), Claim::Claimed);
        let mut sideways = Gesture::new(GestureTarget::Panel, (100, 100), 320, 0, metrics);
        assert_eq!(claim(&mut sideways, (91, 103), 10), Claim::Abandoned);
        // In the bottom band of the desk, a sideways drag switches applications.
        let mut edge = Gesture::new(GestureTarget::Panel, (100, 315), 320, 0, metrics);
        assert_eq!(claim(&mut edge, (70, 315), 10), Claim::Claimed);
        assert_eq!(
            edge.switch((70, 315)),
            Some(Action::Switch(Direction::Older))
        );
    }

    #[test]
    fn a_downward_drag_on_a_card_returns_to_the_desk() {
        let metrics = metrics(1);
        let mut card = Gesture::new(GestureTarget::Card(42), (50, 150), 320, 0, metrics);
        assert_eq!(claim(&mut card, (50, 170), 10), Claim::Claimed);
        assert_eq!(card.target, GestureTarget::Panel);
        assert_eq!(card.base, FULL);
        let mut upward = Gesture::new(GestureTarget::Card(42), (50, 150), 320, 0, metrics);
        assert_eq!(claim(&mut upward, (50, 130), 10), Claim::Claimed);
        assert_eq!(upward.target, GestureTarget::Card(42));
    }

    #[test]
    fn a_card_closes_past_seventy_pixels_or_on_a_flick() {
        for scale in [1, 2] {
            let metrics = metrics(scale);
            let height = 200 * scale;
            assert!(!card_release(70 * scale, height, 0, &metrics));
            assert!(card_release(71 * scale, height, 0, &metrics));
            assert!(card_release(25 * scale, height, 600 * scale, &metrics));
            assert!(!card_release(10 * scale, height, 600 * scale, &metrics));
            assert!(!card_release(150 * scale, height, -600 * scale, &metrics));
            // A small card closes past half of its height.
            assert!(!card_release(20 * scale, 40 * scale, 0, &metrics));
            assert!(card_release(21 * scale, 40 * scale, 0, &metrics));
        }
    }

    #[test]
    fn the_finger_speed_uses_the_last_sample_window() {
        let metrics = metrics(1);
        let mut gesture = Gesture::edge((50, 319), 320, 0, metrics).unwrap();
        claim(&mut gesture, (50, 299), 40);
        assert_eq!(gesture.speed, 500);
        claim(&mut gesture, (50, 289), 60);
        assert_eq!(gesture.speed, 500);
        claim(&mut gesture, (50, 279), 80);
        assert_eq!(gesture.speed, 500);
        claim(&mut gesture, (50, 279), 160);
        assert_eq!(gesture.speed, 0);
    }
}
