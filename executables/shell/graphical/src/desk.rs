#[cfg(feature = "application-failures")]
mod capture;
#[cfg(feature = "application-failures")]
mod failures;

use alloc::{boxed::Box, ffi::CString, string::String, vec::Vec};
use core::{
    cmp::Ordering,
    ffi::{CStr, c_void},
    ptr::null_mut,
};

use crate::{
    error::{Error, Result, ShortcutDirectoryFailure},
    home::{Action, Home},
    views::{self, FULL, Grid, Panels, View, Views},
};
use xila::{
    executable::{self, ExecutableContext, Standard},
    file_system::{Kind, Path},
    graphics::color::Color,
    graphics::{self, lvgl},
    log::{error, warning},
    virtual_file_system::{Directory, hierarchy::ignore_already_exists_error},
};
use xila_shell_shortcut::{SHORTCUT_PATH, Shortcut};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Direction {
    Older,
    Newer,
}

type Object = *mut lvgl::lv_obj_t;
const HIDDEN: lvgl::lv_obj_flag_t = lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN;

struct Stack {
    parent: Object,
    panels: *mut Panels,
    active: Object,
    departing: Object,
    keyboard: *mut lvgl::lv_group_t,
    view: View,
    overview_from_desk: bool,
    changed: bool,
}

impl Stack {
    // SAFETY: the parent and its children must be live under the graphics lock.
    unsafe fn windows(&self) -> impl DoubleEndedIterator<Item = Object> + use<> {
        let parent = self.parent;
        // SAFETY: the iterator is consumed under the graphics lock.
        unsafe {
            (0..lvgl::lv_obj_get_child_count(parent) as i32)
                .map(move |index| lvgl::lv_obj_get_child(parent, index))
                .filter(|object| graphics::Window::from_raw(*object).is_some())
        }
    }

    unsafe fn select(&mut self, object: Object, slide: Option<Direction>) {
        // SAFETY: the lock is held. A non-null object is a live child window.
        unsafe {
            let previous = self.active;
            let previous_view = self.view;
            self.finish_slide();
            self.active = object;
            let animate = slide.filter(|_| {
                self.view == View::Application
                    && previous != object
                    && !previous.is_null()
                    && !object.is_null()
            });
            self.departing = if animate.is_some() {
                previous
            } else {
                null_mut()
            };
            self.view = if object.is_null() {
                View::Desk
            } else {
                View::Application
            };
            let leaving = if previous_view == View::Application {
                previous
            } else {
                null_mut()
            };
            self.move_panels(leaving);
            self.sync_visibility();
            self.sync_keyboard();

            if let Some(direction) = animate {
                let width = lvgl::lv_obj_get_width(self.parent);
                let distance = if direction == Direction::Older {
                    width
                } else {
                    -width
                };
                animate_window(previous, 0, -distance);
                animate_window(object, distance, 0);
            } else if !object.is_null() {
                lvgl::lv_obj_move_foreground(object);
            }

            if self.view == View::Application {
                self.focus_application();
            }
        }
    }

    unsafe fn focus_application(&self) {
        // SAFETY: the active window is live. The default group belongs to the
        // application widgets. Shell buttons use their own group.
        unsafe {
            let group = lvgl::lv_group_get_default();
            if group.is_null() {
                return;
            }
            let matches = |mut widget: Object| {
                while !widget.is_null() && !lvgl::lv_obj_has_flag(widget, HIDDEN) {
                    if widget == self.active {
                        return true;
                    }
                    widget = lvgl::lv_obj_get_parent(widget);
                }
                false
            };
            if matches(lvgl::lv_group_get_focused(group)) {
                return;
            }
            for index in 0..lvgl::lv_group_get_obj_count(group) {
                let widget = lvgl::lv_group_get_obj_by_index(group, index);
                if matches(widget)
                    && !lvgl::lv_obj_has_state(widget, lvgl::lv_state_t_LV_STATE_DISABLED)
                {
                    lvgl::lv_group_focus_obj(widget);
                    return;
                }
            }
        }
    }

    /// Slide the window, the desk and the overview to the current view.
    /// `leaving` is the window that was in front, or null.
    unsafe fn move_panels(&mut self, leaving: Object) {
        // SAFETY: the lock is held. The panels outlive the stack callbacks.
        unsafe {
            let panels = &mut *self.panels;
            panels.view = self.view;
            if self.view == View::Application {
                if panels.lift > 0 {
                    panels.window = self.active;
                }
            } else if panels.window.is_null() && panels.lift < FULL {
                panels.window = leaving;
            }
            let (lift, pull) = self.view.positions();
            panels.animate(Some(lift), Some(pull));
        }
    }

    /// Show the window in front and the window that moves with a lift.
    unsafe fn sync_visibility(&self) {
        // SAFETY: the lock is held and these are live children of the parent.
        unsafe {
            let application = self.view == View::Application;
            let moving = (*self.panels).window;
            for window in self.windows() {
                let visible = window == moving
                    || (application && (window == self.active || window == self.departing));
                views::show(window, visible);
                // Read no coordinate here: LVGL has not laid out the windows yet.
                if window != moving {
                    lvgl::lv_obj_set_y(window, 0);
                }
            }
        }
    }

    /// Give the keypad to the application or to the shell views.
    ///
    /// A keypad with another group belongs to a Core modal, for example a
    /// dialog or a file browser. The modal restores its own previous group
    /// when it closes. The next call then moves the keypad to the current view.
    /// A keypad without a group has none left: the shell took it for a shortcut,
    /// or a modal that closed in a nested order could not restore it.
    unsafe fn sync_keyboard(&self) {
        // SAFETY: the groups and devices stay live under the graphics lock.
        unsafe {
            let group = if self.view == View::Application {
                lvgl::lv_group_get_default()
            } else {
                self.keyboard
            };
            Self::assign_keyboard(group, &*self.panels);
        }
    }

    unsafe fn assign_keyboard(group: *mut lvgl::lv_group_t, panels: &Panels) {
        // SAFETY: the caller holds the lock and keeps the input groups live.
        unsafe {
            let mut device = lvgl::lv_indev_get_next(null_mut());
            while !device.is_null() {
                if lvgl::lv_indev_get_type(device) == lvgl::lv_indev_type_t_LV_INDEV_TYPE_KEYPAD {
                    let current = lvgl::lv_indev_get_group(device);
                    let movable = current.is_null() || panels.owns_keypad(current);
                    if movable && current != group {
                        lvgl::lv_indev_set_group(device, group);
                    }
                }
                device = lvgl::lv_indev_get_next(device);
            }
        }
    }

    unsafe fn finish_slide(&mut self) {
        // SAFETY: the lock is held. Only visit windows still in the parent.
        unsafe {
            if self.departing.is_null() {
                return;
            }
            let mut active_is_live = false;
            for window in self.windows() {
                if window == self.departing || window == self.active {
                    lvgl::lv_anim_delete(window.cast(), Some(set_window_x));
                    lvgl::lv_obj_set_x(window, 0);
                    if window == self.departing {
                        views::show(window, false);
                    }
                    active_is_live |= window == self.active;
                }
            }
            self.departing = null_mut();
            if active_is_live {
                lvgl::lv_obj_move_foreground(self.active);
            }
        }
    }

    unsafe fn switch(&mut self, direction: Direction) {
        // SAFETY: the lock is held and all lookups use the live window tree.
        unsafe {
            self.finish_slide();
            let selected = if self.view != View::Application {
                self.windows().next_back()
            } else {
                match direction {
                    Direction::Older => self.windows().rev().nth(1),
                    Direction::Newer => self.windows().next(),
                }
            };
            if let Some(window) = selected
                && (window != self.active || self.view != View::Application)
            {
                self.select(window, Some(direction));
            }
        }
    }

    unsafe extern "C" fn changed(event: *mut lvgl::lv_event_t) {
        // SAFETY: Desk registers a boxed stack under the graphics lock and
        // removes the callback before freeing it. Act only on direct changes.
        unsafe {
            if lvgl::lv_event_get_target(event) != lvgl::lv_event_get_current_target(event) {
                return;
            }
            let stack = &mut *lvgl::lv_event_get_user_data(event).cast::<Self>();
            let code = lvgl::lv_event_get_code(event);
            if code == lvgl::lv_event_code_t_LV_EVENT_SIZE_CHANGED {
                for window in stack.windows() {
                    prepare_window(window);
                }
                return;
            }
            stack.changed = true;
            if code == lvgl::lv_event_code_t_LV_EVENT_CHILD_CREATED {
                let object = lvgl::lv_obj_get_child(stack.parent, -1);
                if graphics::Window::from_raw(object).is_some() {
                    prepare_window(object);
                    stack.select(object, None);
                }
            } else {
                let panels = &mut *stack.panels;
                let moving = panels.window;
                if !moving.is_null() && !stack.windows().any(|window| window == moving) {
                    // The lifted window closed: end the gesture, so that the
                    // panels follow the view and no longer the finger. Keep
                    // the running slides: each view change replaces them.
                    panels.window = null_mut();
                    panels.hint = 0;
                    panels.cancel = true;
                }
                stack.finish_slide();
                let active = stack.active;
                if !active.is_null() && !stack.windows().any(|window| window == active) {
                    stack.active = stack.windows().next_back().unwrap_or(null_mut());
                    if stack.view == View::Application {
                        stack.select(stack.active, None);
                    }
                }
            }
        }
    }
}

/// The group of the last modal below `object`. A modal that opened before or
/// during the lock is the only owner of a group that the shell does not know.
/// The search reads the live objects, because the modal can be gone.
///
/// # Safety
///
/// The caller holds the graphics lock and `object` is live.
#[cfg(feature = "session-lock")]
unsafe fn modal_group(object: Object, panels: &Panels) -> Option<*mut lvgl::lv_group_t> {
    // SAFETY: guaranteed by the caller.
    unsafe {
        let group = lvgl::lv_obj_get_group(object);
        if !group.is_null() && !panels.owns_keypad(group) {
            return Some(group);
        }
        (0..lvgl::lv_obj_get_child_count(object) as i32)
            .rev()
            .find_map(|index| modal_group(lvgl::lv_obj_get_child(object, index), panels))
    }
}

unsafe fn prepare_window(window: Object) {
    // SAFETY: the caller keeps this window alive under the graphics lock.
    unsafe {
        lvgl::lv_obj_set_align(window, lvgl::lv_align_t_LV_ALIGN_TOP_LEFT);
        lvgl::lv_obj_set_pos(window, 0, 0);
        // Applications end above the home indicator, so that the pill never
        // covers their last line. The desk keeps the full height.
        let height = lvgl::lv_obj_get_content_height(lvgl::lv_obj_get_parent(window))
            - views::navigation_height();
        lvgl::lv_obj_set_size(window, lvgl::lv_pct(100), height.max(0));
    }
}

unsafe extern "C" fn set_window_x(window: *mut c_void, value: i32) {
    // SAFETY: LVGL removes an object's animations when it deletes the object.
    unsafe { lvgl::lv_obj_set_x(window.cast(), value) };
}

unsafe extern "C" fn end_slide(animation: *mut lvgl::lv_anim_t) {
    // SAFETY: the animation still refers to a live window under the lock.
    unsafe {
        let window = (*animation).var.cast();
        if (*animation).end_value == 0 {
            lvgl::lv_obj_move_foreground(window);
        } else {
            views::show(window, false);
            lvgl::lv_obj_set_x(window, 0);
        }
    }
}

unsafe fn animate_window(window: Object, start: i32, end: i32) {
    // SAFETY: the lock is held and the window is live. LVGL copies the
    // animation and drops it if the window closes during the slide.
    unsafe {
        let mut animation = lvgl::lv_anim_t::default();
        lvgl::lv_anim_init(&mut animation);
        lvgl::lv_anim_set_var(&mut animation, window.cast());
        lvgl::lv_anim_set_exec_cb(&mut animation, Some(set_window_x));
        lvgl::lv_anim_set_values(&mut animation, start, end);
        lvgl::lv_anim_set_duration(&mut animation, 150);
        lvgl::lv_anim_set_completed_cb(&mut animation, Some(end_slide));
        if lvgl::lv_anim_start(&animation).is_null() {
            lvgl::lv_obj_set_x(window, 0);
            end_slide(&mut animation);
        }
    }
}

// Each entry on the desk gets a button, icon and label.
const MAXIMUM_DESK_SHORTCUTS: usize = 32;

/// The desk loop calls between two reads of the name in the title, about one
/// second.
const TITLE_READ_PERIOD: u8 = 20;

pub(crate) struct ShortcutEntry {
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) icon: String,
    pub(crate) color: Color,
}

impl ShortcutEntry {
    fn new(path: String, shortcut: Shortcut) -> Self {
        let [red, green, blue] = shortcut.icon_color;
        let color = Color::new(red, green, blue);
        Self {
            path,
            name: shortcut.name,
            icon: shortcut.icon_string,
            color,
        }
    }

    fn order(&self, other: &Self) -> Ordering {
        self.name
            .cmp(&other.name)
            .then_with(|| self.path.cmp(&other.path))
    }

    /// Insert the entry in display order and keep the first entries, regardless
    /// of directory order. Return false when an entry does not fit.
    ///
    /// The list is short. The insertion needs less flash and stack than a sort
    /// of the full list.
    fn retain(self, entries: &mut Vec<Self>) -> bool {
        let fits = entries.len() < MAXIMUM_DESK_SHORTCUTS;
        let index = entries.partition_point(|entry| entry.order(&self).is_lt());
        if !fits {
            if index == entries.len() {
                return false;
            }
            entries.pop();
        }
        entries.insert(index, self);
        fits
    }
}

pub(crate) struct Desk {
    context: &'static ExecutableContext,
    manager: &'static graphics::Manager,
    stack: Box<Stack>,
    views: Views,
    grid: Option<Grid>,
    overview_size: (i32, i32),
    /// The status bar label for the name of the application in front.
    title: Object,
    /// The window that the title names, or null for the desk.
    titled: Object,
    /// Calls since the last read of the name. A rename sends no window event.
    title_age: u8,
    shortcuts: Vec<String>,
    #[cfg(feature = "application-failures")]
    failures: failures::Failures,
    reported_failure: Option<ShortcutDirectoryFailure>,
}

impl Desk {
    /// The layout owns `parent` and `title`. Both must outlive the desk.
    pub(crate) async fn new(
        context: &'static ExecutableContext,
        parent: Object,
        title: Object,
    ) -> Result<Self> {
        let manager = graphics::ffi_manager();
        let (views, stack) = {
            let mut guard = manager.lock().await;
            // SAFETY: the graphics lock is held. The layout owns the parent
            // until after the Desk drops and detaches its callbacks.
            unsafe {
                let mut views = Views::new(parent, &mut guard)?;
                let mut stack = Box::new(Stack {
                    parent,
                    panels: &raw mut *views.panels,
                    active: null_mut(),
                    departing: null_mut(),
                    keyboard: views.keyboard(),
                    view: View::Desk,
                    overview_from_desk: false,
                    changed: false,
                });
                for window in stack.windows() {
                    prepare_window(window);
                }
                stack.active = stack.windows().next_back().unwrap_or(null_mut());
                stack.sync_visibility();
                stack.sync_keyboard();
                for code in [
                    lvgl::lv_event_code_t_LV_EVENT_CHILD_CREATED,
                    lvgl::lv_event_code_t_LV_EVENT_CHILD_DELETED,
                    lvgl::lv_event_code_t_LV_EVENT_SIZE_CHANGED,
                ] {
                    lvgl::lv_obj_add_event_cb(
                        parent,
                        Some(Stack::changed),
                        code,
                        (&raw mut *stack).cast(),
                    );
                }
                (views, stack)
            }
        };
        let mut desk = Self {
            context,
            manager,
            stack,
            views,
            grid: None,
            overview_size: (0, 0),
            title,
            titled: null_mut(),
            title_age: 0,
            shortcuts: Vec::new(),
            #[cfg(feature = "application-failures")]
            failures: failures::Failures::default(),
            reported_failure: None,
        };
        Box::pin(desk.load_desk()).await;
        Ok(desk)
    }

    pub(crate) fn panels(&mut self) -> *mut Panels {
        &raw mut *self.views.panels
    }

    /// Hide the home indicator and the name of the application in front, while
    /// the session is locked. After that, show the indicator and return the
    /// keypad to a modal that is still open. [`Self::run`] does the rest.
    #[cfg(feature = "session-lock")]
    pub(crate) fn set_locked(&mut self, _: &mut graphics::GraphicsGuard<'_>, locked: bool) {
        let panels = &self.views.panels;
        // SAFETY: the guard holds the graphics lock. The desk owns the panels,
        // and the layout keeps the title and the screen.
        unsafe {
            views::show(panels.pill, !locked);
            if locked {
                self.titled = null_mut();
                lvgl::lv_label_set_text(self.title, c"".as_ptr());
            } else if let Some(group) =
                modal_group(lvgl::lv_obj_get_screen(self.stack.parent), panels)
            {
                crate::lock::for_each_keypad(|device| lvgl::lv_indev_set_group(device, group));
            }
        }
    }

    #[inline(never)]
    pub(crate) async fn run(&mut self, home: &mut Home) {
        #[cfg(feature = "application-failures")]
        self.failures.collect().await;
        let (launch, refresh) = {
            let mut guard = self.manager.lock().await;
            #[cfg(feature = "application-failures")]
            self.failures.update(&mut guard);
            let launch = home
                .take_action(&mut guard)
                .and_then(|action| self.apply(&mut guard, action));
            // Also without an action: a modal that closed may have restored a
            // group of an earlier view.
            // SAFETY: the guard protects the live input devices and groups.
            unsafe { self.stack.sync_keyboard() };
            self.update_title(&mut guard);
            (launch, self.update_views(&mut guard))
        };
        if let Some(path) = launch
            && let Err(error) = Box::pin(self.execute_shortcut(&path)).await
        {
            error!("Failed to launch shortcut {path}: {error:?}");
            #[cfg(feature = "application-failures")]
            self.failures.report(path, alloc::format!("{error}"));
        }
        if refresh {
            Box::pin(self.load_desk()).await;
        }
    }

    fn apply(&mut self, guard: &mut graphics::GraphicsGuard<'_>, action: Action) -> Option<String> {
        let stack = &mut *self.stack;
        // SAFETY: the guard holds the graphics lock. Live window lookups use
        // the parent tree. The shell owns the views and their keyboard group.
        unsafe {
            match action {
                Action::Desk | Action::Overview | Action::ShowOverview | Action::Back => {
                    stack.finish_slide();
                    let previous = stack.view;
                    stack.view = match (action, previous) {
                        (Action::Overview, View::Overview) => View::Desk,
                        (Action::ShowOverview, View::Overview) => View::Overview,
                        (Action::Overview | Action::ShowOverview, previous) => {
                            stack.overview_from_desk = previous == View::Desk;
                            View::Overview
                        }
                        (Action::Back, View::Overview) if stack.overview_from_desk => View::Desk,
                        (Action::Back, View::Desk) if !stack.active.is_null() => View::Application,
                        (Action::Back, View::Overview) if !stack.active.is_null() => {
                            View::Application
                        }
                        _ => View::Desk,
                    };
                    let leaving = if previous == View::Application {
                        stack.active
                    } else {
                        null_mut()
                    };
                    if stack.view == View::Application {
                        lvgl::lv_obj_move_foreground(stack.active);
                    }
                    stack.move_panels(leaving);
                    stack.sync_visibility();
                    if stack.view == View::Application {
                        stack.focus_application();
                    }
                }
                Action::Open(identifier)
                    if stack.view == View::Overview || stack.view == View::Desk =>
                {
                    if let Some(window) = stack
                        .windows()
                        .find(|&window| window as usize == identifier)
                    {
                        stack.select(window, None);
                    }
                }
                Action::Switch(direction) => stack.switch(direction),
                Action::CloseWindow(identifier) if stack.view == View::Overview => {
                    if stack.windows().any(|window| window as usize == identifier)
                        && let Err(error) = guard
                            .with_lvgl(|lvgl| {
                                self.manager.send_window_close_request(lvgl, identifier)
                            })
                            .flatten()
                    {
                        warning!("Failed to request window close: {error:?}");
                    }
                }
                Action::Move(key) if stack.view != View::Application => {
                    let columns = self.grid.map_or(1, |grid| grid.columns);
                    self.views
                        .move_focus(key, columns, stack.view == View::Overview);
                }
                Action::Launch(index) if stack.view == View::Desk => {
                    return self.shortcuts.get(index).cloned();
                }
                _ => {}
            }
        }
        None
    }

    /// Show the name of the application in front in the status bar.
    ///
    /// An application sets its name after it creates the window, so the bar is
    /// empty and the name is read again at the next call until there is one.
    fn update_title(&mut self, guard: &mut graphics::GraphicsGuard<'_>) {
        let window = if self.stack.view == View::Application {
            self.stack.active
        } else {
            null_mut()
        };
        // After a change of the windows, a new window can have the address of
        // the window that the title names.
        if window == self.titled
            && !self.stack.changed
            && (window.is_null() || self.title_age < TITLE_READ_PERIOD)
        {
            self.title_age = self.title_age.saturating_add(1);
            return;
        }
        self.title_age = 0;
        let name = if window.is_null() {
            String::new()
        } else {
            guard
                .with_lvgl(|lvgl| self.manager.get_window_caption(lvgl, window as usize))
                .and_then(|caption| caption)
                .map_or_else(|_| String::new(), |(name, _)| name)
        };
        self.titled = if name.is_empty() { null_mut() } else { window };
        // A name that LVGL cannot show clears the title.
        let name = CString::new(name).unwrap_or_default();
        // SAFETY: the guard holds the lock, and the layout keeps the label.
        // LVGL copies the text.
        unsafe {
            if CStr::from_ptr(lvgl::lv_label_get_text(self.title)) != name.as_c_str() {
                lvgl::lv_label_set_text(self.title, name.as_ptr());
            }
        }
    }

    fn update_views(&mut self, guard: &mut graphics::GraphicsGuard<'_>) -> bool {
        // SAFETY: the guard holds the graphics lock and Desk owns the views.
        unsafe {
            let changed = core::mem::take(&mut self.stack.changed);
            // Return to the desk when the last open window closes.
            if changed && self.stack.view == View::Overview && self.stack.windows().next().is_none()
            {
                self.stack.view = View::Desk;
                self.stack.move_panels(null_mut());
                self.stack.sync_keyboard();
            }
            let panels = &*self.views.panels;
            // Each part exists only while it is visible, also during a gesture.
            let desk = views::visible(panels.root);
            let overview = views::visible(panels.overview);
            if !overview {
                self.views.clear_cards();
                self.overview_size = (0, 0);
            }
            if !desk {
                if self.grid.take().is_some() {
                    self.views.clear_pages();
                    self.shortcuts = Vec::new();
                }
                self.views.clear_strip();
                if changed && self.stack.view == View::Application {
                    self.stack.focus_application();
                }
                return false;
            }
            // The grid hides the strip on small displays: then build no icon.
            if !views::visible(panels.strip) {
                self.views.clear_strip();
            } else if (changed || lvgl::lv_obj_get_child_count(panels.strip) == 0)
                && let Err(error) = self.build_strip(guard)
            {
                warning!("Failed to build application strip: {error:?}");
            }
            if let Some(grid) = self.grid {
                self.views.place_rows(grid);
            }

            lvgl::lv_obj_update_layout(panels.root);
            if overview {
                let size = (
                    lvgl::lv_obj_get_width(panels.root),
                    lvgl::lv_obj_get_height(panels.root),
                );
                let resized = core::mem::replace(&mut self.overview_size, size) != size;
                if (changed || resized)
                    && let Err(error) = self.build_overview(guard)
                {
                    warning!("Failed to build overview: {error:?}");
                }
            }
            self.grid != Some(Grid::for_desk(panels.root))
        }
    }

    fn build_overview(&self, guard: &mut graphics::GraphicsGuard<'_>) -> Result<()> {
        // SAFETY: the lock protects the parent, live windows and card tree.
        unsafe {
            self.views.clear_cards();
            self.views.prepare_cards();
            for window in self.stack.windows().rev() {
                let identifier = window as usize;
                let index = lvgl::lv_obj_get_index(window) as usize;
                let ((icon, color), (name, title)) = guard.with_lvgl(|lvgl| {
                    Ok::<_, graphics::Error>((
                        self.manager.get_window_icon(lvgl, index)?,
                        self.manager.get_window_caption(lvgl, identifier)?,
                    ))
                })??;
                let name = if name.is_empty() {
                    xila::internationalization::t!("overview.application")
                } else {
                    &name
                };
                self.views
                    .add_card(identifier, &icon, color, name, &title)?;
            }
            self.views.focus_overview(self.stack.active as usize);
        }
        Ok(())
    }

    fn build_strip(&self, guard: &mut graphics::GraphicsGuard<'_>) -> Result<()> {
        // SAFETY: the graphics lock protects the strip and all live windows.
        unsafe {
            self.views.clear_strip();
            for window in self.stack.windows() {
                let identifier = window as usize;
                let index = lvgl::lv_obj_get_index(window) as usize;
                let (icon, color) =
                    guard.with_lvgl(|lvgl| self.manager.get_window_icon(lvgl, index))??;
                self.views.add_strip_icon(identifier, &icon, color)?;
            }
        }
        Ok(())
    }

    async fn load_desk(&mut self) {
        let entries = self.read_shortcuts().await;
        graphics::lock!(self.manager, {
            // SAFETY: the lock protects the view tree. A window can open while
            // the shortcut directory is read, so check the view again.
            unsafe {
                let root = self.views.panels.root;
                if views::visible(root) {
                    lvgl::lv_obj_update_layout(root);
                    let grid = Grid::for_desk(root);
                    self.views.clear_pages();
                    self.shortcuts.clear();
                    if let Err(error) = self.views.build_pages(grid, entries, &mut self.shortcuts) {
                        warning!("Failed to build desk: {error:?}");
                    }
                    self.grid = Some(grid);
                }
            }
        });
    }

    /// The entries of the desk in display order.
    async fn read_shortcuts(&mut self) -> Vec<ShortcutEntry> {
        let task = self
            .context
            .task_manager
            .get_current_task_identifier()
            .await;
        let file_system = self.context.virtual_file_system;
        let mut entries = Vec::new();
        let mut all_fit = true;
        let mut buffer = Vec::new();

        let creation = file_system.create_directory(task, &SHORTCUT_PATH).await;
        match Directory::open(file_system, task, SHORTCUT_PATH).await {
            Ok(directory) => {
                self.reported_failure = None;
                for entry in directory
                    .filter(|entry| entry.kind == Kind::File && entry.name.ends_with(".json"))
                {
                    match Shortcut::read(self.context, &entry.name, &mut buffer).await {
                        Ok(shortcut) => {
                            all_fit &=
                                ShortcutEntry::new(entry.name, shortcut).retain(&mut entries);
                        }
                        Err(error) => warning!("Failed to read shortcut {}: {error:?}", entry.name),
                    }
                }
            }
            Err(opening) => {
                let failure = ShortcutDirectoryFailure {
                    creation: ignore_already_exists_error(creation).err(),
                    opening,
                };
                if self.reported_failure != Some(failure) {
                    warning!("{:?}", Error::FailedToReadShortcutDirectory(failure));
                }
                self.reported_failure = Some(failure);
            }
        }

        let bundles = Path::APPLICATION_BUNDLES;
        match Directory::open(file_system, task, bundles).await {
            Ok(directory) => {
                for bundle in directory
                    .filter(|entry| entry.kind == Kind::Directory && !entry.name.starts_with('.'))
                {
                    let Some(shortcuts) = bundles
                        .append(&bundle.name)
                        .and_then(|directory| directory.append("shortcuts"))
                    else {
                        continue;
                    };
                    let directory = match Directory::open(file_system, task, &shortcuts).await {
                        Ok(directory) => directory,
                        Err(xila::io_error::Kind::NotFound) => continue,
                        Err(error) => {
                            warning!("Failed to open shortcuts for {}: {error:?}", bundle.name);
                            continue;
                        }
                    };
                    for entry in directory.filter(|entry| {
                        entry.kind == Kind::File
                            && xila_shell_shortcut::is_bundle_shortcut(&entry.name)
                    }) {
                        let Some(path) = Path::append(&shortcuts, &entry.name) else {
                            continue;
                        };
                        match Shortcut::read_from_path(self.context, &path, &mut buffer).await {
                            Ok(shortcut) => {
                                all_fit &= ShortcutEntry::new(path.as_str().into(), shortcut)
                                    .retain(&mut entries);
                            }
                            Err(error) => {
                                warning!("Failed to read shortcut {}: {error:?}", path.as_str())
                            }
                        }
                    }
                }
            }
            Err(xila::io_error::Kind::NotFound) => {}
            Err(error) => warning!("Failed to open application bundles: {error:?}"),
        }
        if !all_fit {
            warning!(
                "The desk displays the first {MAXIMUM_DESK_SHORTCUTS} shortcuts in display order"
            );
        }
        entries
    }

    async fn execute_shortcut(&mut self, shortcut_name: &str) -> Result<()> {
        let task = self
            .context
            .task_manager
            .get_current_task_identifier()
            .await;

        let mut buffer = Vec::new();

        let mut shortcut = if shortcut_name.starts_with('/') {
            Shortcut::read_from_path(
                self.context,
                xila::file_system::Path::from_str(shortcut_name),
                &mut buffer,
            )
            .await?
        } else {
            Shortcut::read(self.context, shortcut_name, &mut buffer).await?
        };
        if shortcut_name.starts_with('/') {
            let bundle = xila_shell_shortcut::bundle_root(Path::from_str(shortcut_name))?;
            shortcut.resolve_bundle_paths(bundle)?;
        }

        let standard = Standard::open(
            &"/devices/standard_io/null",
            &"/devices/standard_io/null",
            &"/devices/standard_io/null",
            task,
            self.context.virtual_file_system,
            self.context,
        )
        .await
        .map_err(Error::FailedToOpenStandardFile)?;

        #[cfg(feature = "application-failures")]
        let (standard, error) = {
            let mut standard = standard;
            let error = match capture::open(self.context.virtual_file_system, task).await {
                Ok((writer, reader)) => {
                    standard.standard_error = writer;
                    Some(reader)
                }
                Err(error) => {
                    warning!("Cannot capture standard error: {error:?}");
                    None
                }
            };
            (standard, error)
        };

        let (command, arguments) = shortcut.take_launch();
        let result = executable::execute(self.context, &*command, arguments, standard, None)
            .await
            .map_err(Error::FailedToExecuteShortcut);

        #[cfg(not(feature = "application-failures"))]
        result?;
        #[cfg(feature = "application-failures")]
        match result {
            Ok(handle) => self.failures.running.push(failures::Application {
                name: shortcut.name,
                handle,
                error,
            }),
            Err(error) => {
                error!("Failed to launch shortcut {shortcut_name}: {error:?}");
                self.failures
                    .report(shortcut.name, alloc::format!("{error}"));
            }
        }

        Ok(())
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        let mut guard = self.manager.synchronous_lock();
        #[cfg(feature = "application-failures")]
        self.failures.close(&mut guard);
        // SAFETY: the lock excludes the callbacks. Layout keeps parent
        // alive until it moves the surviving windows back to the screen.
        unsafe {
            let stack = &mut *self.stack;
            lvgl::lv_obj_remove_event_cb_with_user_data(
                stack.parent,
                Some(Stack::changed),
                (&raw mut *stack).cast(),
            );
            stack.finish_slide();
            self.views.panels.stop();
            for window in stack.windows() {
                views::show(window, true);
                lvgl::lv_obj_set_y(window, 0);
            }
            // An open modal keeps its devices and restores focus when it closes.
            Stack::assign_keyboard(lvgl::lv_group_get_default(), &self.views.panels);
            self.views.delete(&mut guard);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: String, path: &str) -> ShortcutEntry {
        ShortcutEntry {
            path: path.into(),
            name,
            icon: String::new(),
            color: Color::WHITE,
        }
    }

    #[test]
    fn the_desk_keeps_the_first_shortcuts_in_display_order() {
        let mut entries = Vec::new();
        // 37 and 40 have no common factor, so the names are all different.
        for index in 0..40 {
            let name = alloc::format!("{:02}", index * 37 % 40);
            let fits = entry(name, "/").retain(&mut entries);
            assert_eq!(fits, index < MAXIMUM_DESK_SHORTCUTS);
        }
        let expected: Vec<_> = (0..MAXIMUM_DESK_SHORTCUTS)
            .map(|index| alloc::format!("{index:02}"))
            .collect();
        assert!(entries.iter().map(|entry| &entry.name).eq(&expected));
        assert_eq!(entries.capacity(), MAXIMUM_DESK_SHORTCUTS);
    }

    #[test]
    fn shortcuts_with_the_same_name_use_the_order_of_their_paths() {
        let mut entries = Vec::new();
        for path in ["/b", "/c", "/a"] {
            entry("Same".into(), path).retain(&mut entries);
        }
        assert!(
            entries
                .iter()
                .map(|entry| &*entry.path)
                .eq(["/a", "/b", "/c"])
        );
    }
}
