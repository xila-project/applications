use crate::error::{Error, Result};
use alloc::{boxed::Box, ffi::CString};
use core::{ffi::CStr, ptr::null_mut};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex};
#[cfg(any(feature = "keyboard-azerty", feature = "keyboard-qwertz"))]
use xila::graphics::KeyboardLayout;
use xila::graphics::appearance::{Appearance, MINIMUM_BRIGHTNESS};
use xila::{
    executable::ExecutableContext,
    graphics::{self, Event, EventKind, lvgl},
    internationalization::t,
};

/// `Appearance::save` writes one temporary file per user, so saves must not
/// overlap. The graphics lock cannot serialize them: a save can suspend.
static SAVE: Mutex<CriticalSectionRawMutex, ()> = Mutex::new(());

pub struct AppearanceTab {
    context: &'static ExecutableContext,
    appearance: Appearance,
    load_failed: bool,
    dark_mode: *mut lvgl::lv_obj_t,
    #[cfg(feature = "high-contrast")]
    high_contrast: *mut lvgl::lv_obj_t,
    primary: *mut lvgl::lv_obj_t,
    secondary: *mut lvgl::lv_obj_t,
    /// Present only when the screen has brightness control.
    brightness: *mut lvgl::lv_obj_t,
    brightness_value: *mut lvgl::lv_obj_t,
    has_brightness: bool,
    /// Whether the brightness on screen is the saved one.
    brightness_saved: bool,
    status: *mut lvgl::lv_obj_t,
    pending: Option<Change>,
    /// Present only when the screen has brightness control.
    #[cfg(feature = "screen_idle")]
    idle: IdleControls,
    #[cfg(feature = "session-lock")]
    lock: LockControl,
    #[cfg(any(feature = "keyboard-azerty", feature = "keyboard-qwertz"))]
    keyboard_layout: *mut lvgl::lv_obj_t,
}

/// A change that an event asked for. It is applied and saved after the
/// graphics lock is released.
enum Change {
    Theme(Appearance),
    Brightness {
        level: u8,
        settled: bool,
    },
    #[cfg(feature = "screen_idle")]
    Idle,
    #[cfg(feature = "session-lock")]
    Lock(bool),
    #[cfg(any(feature = "keyboard-azerty", feature = "keyboard-qwertz"))]
    KeyboardLayout,
}

/// The controls for the screen idle timeouts.
#[cfg(feature = "screen_idle")]
struct IdleControls {
    dim: *mut lvgl::lv_obj_t,
    off: *mut lvgl::lv_obj_t,
}

/// The switch of the session lock and the stored choice.
#[cfg(feature = "session-lock")]
struct LockControl {
    /// Present only when the screen has brightness control.
    switch: *mut lvgl::lv_obj_t,
    enabled: bool,
}

/// The timeouts that the dropdowns offer, in seconds. Zero is never.
#[cfg(feature = "screen_idle")]
const IDLE_CHOICES: [u16; 7] = [0, 30, 60, 120, 300, 600, 1800];

/// The dropdown position of the choice nearest to a saved timeout.
#[cfg(feature = "screen_idle")]
fn idle_position(seconds: u16) -> u32 {
    IDLE_CHOICES
        .iter()
        .enumerate()
        .min_by_key(|(_, choice)| choice.abs_diff(seconds))
        .map_or(0, |(position, _)| position as u32)
}

/// Lowest slider position, in percent: the slider can dim the screen but
/// never turn it dark.
const MINIMUM_BRIGHTNESS_PERCENT: u8 = 10;

const _: () = assert!(percent_to_brightness(MINIMUM_BRIGHTNESS_PERCENT) >= MINIMUM_BRIGHTNESS);

/// Converts a slider position, in percent, to a screen brightness level.
const fn percent_to_brightness(percent: u8) -> u8 {
    ((percent as u16 * 255 + 50) / 100) as u8
}

/// Converts a screen brightness level to the nearest slider position.
const fn brightness_to_percent(level: u8) -> u8 {
    ((level as u16 * 100 + 127) / 255) as u8
}

impl AppearanceTab {
    pub async fn new(context: &'static ExecutableContext) -> Self {
        let task = context.task_manager.get_current_task_identifier().await;
        let loaded =
            Appearance::load(graphics::ffi_manager(), context.virtual_file_system, task).await;
        if let Err(error) = &loaded {
            xila::log::warning!("Could not read appearance preferences: {}", error);
        }
        let has_brightness = graphics::ffi_manager().get_brightness().await.is_ok();
        Self {
            context,
            load_failed: loaded.is_err(),
            appearance: loaded.unwrap_or_default(),
            dark_mode: null_mut(),
            #[cfg(feature = "high-contrast")]
            high_contrast: null_mut(),
            primary: null_mut(),
            secondary: null_mut(),
            brightness: null_mut(),
            brightness_value: null_mut(),
            has_brightness,
            brightness_saved: true,
            status: null_mut(),
            pending: None,
            #[cfg(feature = "screen_idle")]
            idle: IdleControls {
                dim: null_mut(),
                off: null_mut(),
            },
            #[cfg(feature = "session-lock")]
            lock: LockControl {
                switch: null_mut(),
                enabled: crate::session_lock_is_enabled(context, task).await,
            },
            #[cfg(any(feature = "keyboard-azerty", feature = "keyboard-qwertz"))]
            keyboard_layout: null_mut(),
        }
    }

    /// Build the tab. The caller holds the graphics lock.
    pub fn create_ui(&mut self, parent: *mut lvgl::lv_obj_t) -> Result<*mut lvgl::lv_obj_t> {
        unsafe {
            let tab = check(lvgl::lv_tabview_add_tab(
                parent,
                t!(c"tabs.appearance").as_ptr(),
            ))?;
            super::setup_page(tab);

            // Every setting is one row: its name, then its control.
            let row = super::setting_row(tab, t!(c"appearance.fields.dark_mode"))?;
            self.dark_mode = check(lvgl::lv_switch_create(row))?;
            #[cfg(feature = "high-contrast")]
            {
                let row = super::setting_row(tab, t!(c"appearance.fields.high_contrast"))?;
                self.high_contrast = check(lvgl::lv_switch_create(row))?;
            }

            // LVGL copies this options string; no per-preset objects are needed.
            let options = CString::new(alloc::format!(
                "{}\n{}\n{}\n{}\n{}\n{}",
                t!("appearance.colors.zinc_auto"),
                t!("appearance.colors.blue"),
                t!("appearance.colors.green"),
                t!("appearance.colors.orange"),
                t!("appearance.colors.rose"),
                t!("appearance.colors.violet")
            ))?;
            // A dropdown cuts the text that does not fit beside its symbol. The
            // compact width holds the longest English option.
            let width = if super::is_compact() { 164 } else { 220 };
            let row = super::setting_row(tab, t!(c"appearance.fields.primary_color"))?;
            self.primary = check(lvgl::lv_dropdown_create(row))?;
            lvgl::lv_dropdown_set_options(self.primary, options.as_ptr());
            lvgl::lv_obj_set_width(self.primary, width);
            let row = super::setting_row(tab, t!(c"appearance.fields.secondary_color"))?;
            self.secondary = check(lvgl::lv_dropdown_create(row))?;
            lvgl::lv_dropdown_set_options(self.secondary, options.as_ptr());
            lvgl::lv_obj_set_width(self.secondary, width);
            if self.has_brightness {
                let row = super::setting_row(tab, t!(c"appearance.fields.brightness"))?;
                self.brightness = check(lvgl::lv_slider_create(row))?;
                lvgl::lv_slider_set_range(
                    self.brightness,
                    i32::from(MINIMUM_BRIGHTNESS_PERCENT),
                    100,
                );
                // Leave room for the value label within the dropdowns' width.
                lvgl::lv_obj_set_width(self.brightness, width - 56);
                self.brightness_value = create_label(row, c"")?;
                lvgl::lv_obj_set_width(self.brightness_value, 48);
                lvgl::lv_obj_set_style_text_align(
                    self.brightness_value,
                    lvgl::lv_text_align_t_LV_TEXT_ALIGN_RIGHT,
                    0,
                );
            }
            #[cfg(feature = "screen_idle")]
            if self.has_brightness {
                // LVGL copies this options string.
                let options = CString::new(alloc::format!(
                    "{}\n{}\n{}\n{}\n{}\n{}\n{}",
                    t!("appearance.idle.never"),
                    t!("appearance.idle.seconds_30"),
                    t!("appearance.idle.minutes_1"),
                    t!("appearance.idle.minutes_2"),
                    t!("appearance.idle.minutes_5"),
                    t!("appearance.idle.minutes_10"),
                    t!("appearance.idle.minutes_30")
                ))?;
                let row = super::setting_row(tab, t!(c"appearance.fields.screen_dim"))?;
                self.idle.dim = check(lvgl::lv_dropdown_create(row))?;
                lvgl::lv_dropdown_set_options(self.idle.dim, options.as_ptr());
                lvgl::lv_obj_set_width(self.idle.dim, width);
                let row = super::setting_row(tab, t!(c"appearance.fields.screen_off"))?;
                self.idle.off = check(lvgl::lv_dropdown_create(row))?;
                lvgl::lv_dropdown_set_options(self.idle.off, options.as_ptr());
                lvgl::lv_obj_set_width(self.idle.off, width);
                #[cfg(feature = "session-lock")]
                {
                    let row = super::setting_row(tab, t!(c"appearance.fields.session_lock"))?;
                    self.lock.switch = check(lvgl::lv_switch_create(row))?;
                }
            }
            #[cfg(any(feature = "keyboard-azerty", feature = "keyboard-qwertz"))]
            {
                // Position 0 follows the language. The names of the layouts
                // are the same in each language.
                let mut options = alloc::string::String::from(t!("appearance.keyboard.automatic"));
                for layout in KeyboardLayout::AVAILABLE {
                    options.push('\n');
                    options.push_str(layout.name().to_str().unwrap_or_default());
                }
                // LVGL copies this options string.
                let options = CString::new(options)?;
                let row = super::setting_row(tab, t!(c"appearance.fields.keyboard_layout"))?;
                self.keyboard_layout = check(lvgl::lv_dropdown_create(row))?;
                lvgl::lv_dropdown_set_options(self.keyboard_layout, options.as_ptr());
                lvgl::lv_obj_set_width(self.keyboard_layout, width);
            }
            self.sync_controls();
            self.status = create_label(tab, c"")?;
            lvgl::lv_obj_set_width(self.status, lvgl::lv_pct(100));
            lvgl::lv_label_set_long_mode(
                self.status,
                lvgl::lv_label_long_mode_t_LV_LABEL_LONG_MODE_WRAP,
            );
            if self.load_failed {
                self.set_status(
                    t!(c"errors.could_not_load_appearance_choose_settings_to_save_a_replacement"),
                    true,
                );
            }
            Ok(tab)
        }
    }

    /// Read the new value of a control. The caller holds the graphics lock.
    /// [`Self::run_pending`] applies and saves it after the lock is released.
    pub fn handle_event(&mut self, event: &Event) -> bool {
        if !self.brightness.is_null() && event.is_target(self.brightness) {
            // A press that is lost, for example to a scroll of the tab, ends
            // like a release: the level on screen must not stay unsaved.
            if matches!(
                event.code,
                EventKind::ValueChanged | EventKind::Released | EventKind::PressLost
            ) {
                // SAFETY: the slider is live and the caller holds the lock.
                unsafe {
                    let percent = lvgl::lv_slider_get_value(self.brightness)
                        .clamp(i32::from(MINIMUM_BRIGHTNESS_PERCENT), 100)
                        as u8;
                    self.show_brightness(percent);
                    self.pending = Some(Change::Brightness {
                        level: percent_to_brightness(percent),
                        settled: !lvgl::lv_obj_has_state(self.brightness, lvgl::LV_STATE_PRESSED),
                    });
                }
                return true;
            }
            return false;
        }
        #[cfg(feature = "screen_idle")]
        if event.code == EventKind::ValueChanged
            && !self.idle.dim.is_null()
            && (event.is_target(self.idle.dim) || event.is_target(self.idle.off))
        {
            self.change_idle(event.is_target(self.idle.dim));
            return true;
        }
        #[cfg(feature = "session-lock")]
        if event.code == EventKind::ValueChanged
            && !self.lock.switch.is_null()
            && event.is_target(self.lock.switch)
        {
            // SAFETY: the switch is live and the caller holds the lock.
            let enabled =
                unsafe { lvgl::lv_obj_has_state(self.lock.switch, lvgl::LV_STATE_CHECKED) };
            self.pending = Some(Change::Lock(enabled));
            return true;
        }
        #[cfg(any(feature = "keyboard-azerty", feature = "keyboard-qwertz"))]
        if event.code == EventKind::ValueChanged && event.is_target(self.keyboard_layout) {
            // SAFETY: the dropdown is live and the caller holds the lock.
            let position = unsafe { lvgl::lv_dropdown_get_selected(self.keyboard_layout) };
            self.appearance.keyboard_layout = (position as usize)
                .checked_sub(1)
                .and_then(|index| KeyboardLayout::AVAILABLE.get(index).copied());
            self.pending = Some(Change::KeyboardLayout);
            return true;
        }
        let theme_controls = [
            self.dark_mode,
            #[cfg(feature = "high-contrast")]
            self.high_contrast,
            self.primary,
            self.secondary,
        ];
        if event.code != EventKind::ValueChanged
            || !theme_controls
                .into_iter()
                .any(|widget| event.is_target(widget))
        {
            return false;
        }
        // SAFETY: the controls are live and the caller holds the lock.
        let appearance = unsafe {
            Appearance {
                is_dark: lvgl::lv_obj_has_state(self.dark_mode, lvgl::LV_STATE_CHECKED),
                primary: lvgl::lv_dropdown_get_selected(self.primary) as u8,
                secondary: lvgl::lv_dropdown_get_selected(self.secondary) as u8,
                #[cfg(feature = "high-contrast")]
                high_contrast: lvgl::lv_obj_has_state(self.high_contrast, lvgl::LV_STATE_CHECKED),
                ..self.appearance
            }
        };
        // SAFETY: the controls are live and the caller holds the lock.
        #[cfg(feature = "high-contrast")]
        unsafe {
            self.disable_colors(appearance.high_contrast);
        }
        self.pending = Some(Change::Theme(appearance));
        true
    }

    #[cfg(feature = "screen_idle")]
    fn change_idle(&mut self, dim_changed: bool) {
        let control = if dim_changed {
            self.idle.dim
        } else {
            self.idle.off
        };
        // SAFETY: the caller holds the graphics lock and the control is live.
        let position = unsafe { lvgl::lv_dropdown_get_selected(control) } as usize;
        let Some(&seconds) = IDLE_CHOICES.get(position) else {
            return;
        };
        let idle = &mut self.appearance.screen_idle;
        if dim_changed {
            idle.dim_seconds = seconds;
        } else {
            idle.off_seconds = seconds;
        }
        self.pending = Some(Change::Idle);
    }

    /// Apply the recorded change and save it. The caller must not hold the
    /// graphics lock.
    pub async fn run_pending(&mut self, graphics_manager: &'static graphics::Manager) {
        if let Some(change) = self.pending.take() {
            // A block of its own, as for the change of the password.
            Box::pin(self.apply_change(graphics_manager, change)).await;
        }
    }

    async fn apply_change(&mut self, graphics_manager: &'static graphics::Manager, change: Change) {
        match change {
            // The brightness is applied at once, while the slider moves, and
            // saved when it settles: after a drag, or after each keypad step.
            Change::Brightness { level, settled } => {
                if level != self.appearance.brightness {
                    let appearance = Appearance {
                        brightness: level,
                        ..self.appearance
                    };
                    let result = appearance.apply_brightness(graphics_manager).await;
                    if !self.accept(graphics_manager, appearance, result).await {
                        return;
                    }
                    self.brightness_saved = false;
                }
                if !settled || self.brightness_saved {
                    return;
                }
                self.brightness_saved = true;
            }
            // Not `Appearance::apply`: it holds the graphics lock across the
            // awaits of the brightness change.
            Change::Theme(appearance) => {
                // Without the feature, no second future wraps `update_theme`.
                #[cfg(feature = "high-contrast")]
                let mut result = apply_theme(graphics_manager, appearance).await;
                #[cfg(not(feature = "high-contrast"))]
                let mut result = {
                    let (primary, secondary) = appearance.colors();
                    graphics_manager
                        .update_theme(primary, secondary, appearance.is_dark)
                        .await
                };
                if result.is_ok() {
                    result = appearance.apply_brightness(graphics_manager).await;
                }
                if !self.accept(graphics_manager, appearance, result).await {
                    return;
                }
            }
            #[cfg(feature = "screen_idle")]
            Change::Idle => {
                let mut guard = graphics_manager.lock().await;
                graphics_manager.set_screen_idle(&mut guard, self.appearance.screen_idle);
            }
            #[cfg(feature = "session-lock")]
            Change::Lock(enabled) => {
                Box::pin(self.change_lock(graphics_manager, enabled)).await;
                return;
            }
            #[cfg(any(feature = "keyboard-azerty", feature = "keyboard-qwertz"))]
            Change::KeyboardLayout => {
                let layout = self.appearance.keyboard_layout;
                apply_keyboard_layout(graphics_manager, layout.unwrap_or(KeyboardLayout::DEFAULT))
                    .await;
            }
        }
        self.save(graphics_manager).await;
    }

    /// Store the choice of the session lock. After a failure, the switch shows
    /// the stored choice again.
    #[cfg(feature = "session-lock")]
    async fn change_lock(&mut self, graphics_manager: &'static graphics::Manager, enabled: bool) {
        use crate::SessionLockError;

        let task = self
            .context
            .task_manager
            .get_current_task_identifier()
            .await;
        let result = crate::set_session_lock(self.context, task, enabled).await;
        let (message, is_error) = match result {
            Ok(()) => (t!(c"appearance.status.saved"), false),
            Err(SessionLockError::PasswordNotSet) => {
                (t!(c"appearance.status.lock_needs_password"), true)
            }
            Err(SessionLockError::Storage(error)) => {
                xila::log::warning!("Could not save the choice of the session lock: {}", error);
                (t!(c"appearance.status.lock_not_saved"), true)
            }
        };
        self.lock.enabled = crate::session_lock_is_enabled(self.context, task).await;
        let _guard = graphics_manager.lock().await;
        // SAFETY: the guard holds the lock and the controls belong to the
        // Settings window.
        unsafe {
            self.sync_controls();
            self.set_status(message, is_error);
        }
    }

    /// Keep an applied appearance, or restore the controls and report the
    /// failure.
    async fn accept(
        &mut self,
        graphics_manager: &'static graphics::Manager,
        appearance: Appearance,
        result: graphics::Result<()>,
    ) -> bool {
        let Err(error) = result else {
            self.appearance = appearance;
            return true;
        };
        xila::log::warning!("Could not apply appearance: {}", error);
        let _guard = graphics_manager.lock().await;
        // SAFETY: the guard holds the lock and the controls belong to the
        // Settings window.
        unsafe {
            self.sync_controls();
            self.set_status(t!(c"errors.could_not_apply_appearance"), true);
        }
        false
    }

    /// Saves the current appearance and reports the outcome.
    async fn save(&self, graphics_manager: &'static graphics::Manager) {
        let task = self
            .context
            .task_manager
            .get_current_task_identifier()
            .await;
        let result = {
            let _save = SAVE.lock().await;
            self.appearance
                .save(self.context.virtual_file_system, task)
                .await
        };
        if let Err(error) = &result {
            xila::log::warning!("Could not save appearance preferences: {}", error);
        }
        let _guard = graphics_manager.lock().await;
        // SAFETY: the guard holds the lock and the label belongs to the
        // Settings window.
        unsafe {
            match result {
                Ok(()) => self.set_status(t!(c"appearance.status.saved"), false),
                Err(_) => self.set_status(t!(c"appearance.status.applied_not_saved"), true),
            }
        }
    }

    unsafe fn show_brightness(&self, percent: u8) {
        unsafe {
            let text = alloc::format!("{percent} %");
            if let Ok(text) = CString::new(text) {
                lvgl::lv_label_set_text(self.brightness_value, text.as_ptr());
            }
        }
    }

    unsafe fn sync_controls(&self) {
        unsafe {
            lvgl::lv_obj_set_state(
                self.dark_mode,
                lvgl::LV_STATE_CHECKED,
                self.appearance.is_dark,
            );
            #[cfg(feature = "high-contrast")]
            {
                lvgl::lv_obj_set_state(
                    self.high_contrast,
                    lvgl::LV_STATE_CHECKED,
                    self.appearance.high_contrast,
                );
                self.disable_colors(self.appearance.high_contrast);
            }
            lvgl::lv_dropdown_set_selected(self.primary, u32::from(self.appearance.primary));
            lvgl::lv_dropdown_set_selected(self.secondary, u32::from(self.appearance.secondary));
            if !self.brightness.is_null() {
                let percent = brightness_to_percent(self.appearance.brightness)
                    .max(MINIMUM_BRIGHTNESS_PERCENT);
                lvgl::lv_slider_set_value(self.brightness, i32::from(percent), false);
                self.show_brightness(percent);
            }
            #[cfg(feature = "screen_idle")]
            if !self.idle.dim.is_null() {
                let idle = self.appearance.screen_idle;
                lvgl::lv_dropdown_set_selected(self.idle.dim, idle_position(idle.dim_seconds));
                lvgl::lv_dropdown_set_selected(self.idle.off, idle_position(idle.off_seconds));
            }
            #[cfg(feature = "session-lock")]
            if !self.lock.switch.is_null() {
                lvgl::lv_obj_set_state(self.lock.switch, lvgl::LV_STATE_CHECKED, self.lock.enabled);
            }
            #[cfg(any(feature = "keyboard-azerty", feature = "keyboard-qwertz"))]
            {
                let position = KeyboardLayout::AVAILABLE
                    .iter()
                    .position(|layout| Some(*layout) == self.appearance.keyboard_layout)
                    .map_or(0, |index| index as u32 + 1);
                lvgl::lv_dropdown_set_selected(self.keyboard_layout, position);
            }
        }
    }

    /// The high contrast palette replaces both colors, so their choice has no
    /// effect while it is on.
    #[cfg(feature = "high-contrast")]
    unsafe fn disable_colors(&self, high_contrast: bool) {
        for control in [self.primary, self.secondary] {
            unsafe {
                lvgl::lv_obj_set_state(control, lvgl::lv_state_t_LV_STATE_DISABLED, high_contrast)
            };
        }
    }

    unsafe fn set_status(&self, message: &CStr, error: bool) {
        unsafe {
            lvgl::lv_label_set_text(self.status, message.as_ptr());
            lvgl::lv_theme_shadcn_set_error(self.status, error);
        }
    }
}

/// Apply the palette of `appearance` to the displays.
#[cfg(feature = "high-contrast")]
async fn apply_theme(manager: &graphics::Manager, appearance: Appearance) -> graphics::Result<()> {
    if appearance.high_contrast {
        return manager.update_high_contrast_theme(appearance.is_dark).await;
    }
    let (primary, secondary) = appearance.colors();
    manager
        .update_theme(primary, secondary, appearance.is_dark)
        .await
}

/// Select the layout of the system keyboard.
///
/// Core takes the graphics guard for this call, which awaits its display state.
/// The graphics loop of Core awaits the same state under the same lock, and no
/// holder of that state waits for the lock.
#[cfg(any(feature = "keyboard-azerty", feature = "keyboard-qwertz"))]
#[expect(
    clippy::await_holding_invalid_type,
    reason = "Core takes the graphics guard for this call"
)]
async fn apply_keyboard_layout(manager: &'static graphics::Manager, layout: KeyboardLayout) {
    let mut guard = manager.lock().await;
    manager.set_keyboard_layout(&mut guard, layout).await;
}

fn check(object: *mut lvgl::lv_obj_t) -> Result<*mut lvgl::lv_obj_t> {
    if object.is_null() {
        Err(Error::FailedToCreateUiElement)
    } else {
        Ok(object)
    }
}

unsafe fn create_label(parent: *mut lvgl::lv_obj_t, text: &CStr) -> Result<*mut lvgl::lv_obj_t> {
    unsafe {
        let label = check(lvgl::lv_label_create(parent))?;
        lvgl::lv_label_set_text(label, text.as_ptr());
        Ok(label)
    }
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) mod tests {
    use super::*;
    use crate::appearance::tests::screen_brightness;
    use xila::graphics::appearance::Appearance;
    use xila::graphics::color::Color;

    /// Handle an event under the lock and run its change without it, like
    /// `Settings::handle_events`.
    async fn handle(
        event: Event,
        tab: &mut AppearanceTab,
        graphics: &'static xila::graphics::Manager,
        guard: &mut Option<xila::graphics::GraphicsGuard<'static>>,
    ) -> bool {
        let handled = tab.handle_event(&event);
        *guard = None;
        tab.run_pending(graphics).await;
        *guard = Some(graphics.lock().await);
        handled
    }

    pub async fn exercise_ui(
        context: &'static xila::executable::ExecutableContext,
        graphics: &'static xila::graphics::Manager,
    ) {
        let mut guard = Some(graphics.lock().await);
        unsafe {
            let display = lvgl::lv_display_get_default();
            let saved = *lvgl::lv_theme_shadcn_get_palette(display);
            assert!(!saved.dark);
            let expected = Appearance {
                is_dark: false,
                primary: 2,
                secondary: 5,
                ..Appearance::default()
            }
            .colors();
            assert_eq!(Color::from(saved.primary), expected.0);
            assert_eq!(Color::from(saved.secondary), expected.1);

            // Keep assertion unwinding from dropping a window while this test
            // holds the LVGL lock. Successful runs clean up after unlocking.
            let mut window = core::mem::ManuallyDrop::new(
                guard
                    .as_mut()
                    .unwrap()
                    .with_lvgl(|lvgl| graphics.create_window(lvgl))
                    .unwrap()
                    .unwrap(),
            );
            let mut other = core::mem::ManuallyDrop::new(
                guard
                    .as_mut()
                    .unwrap()
                    .with_lvgl(|lvgl| graphics.create_window(lvgl))
                    .unwrap()
                    .unwrap(),
            );
            let button = lvgl::lv_button_create(other.as_object());
            let tabview = lvgl::lv_tabview_create(window.as_object());
            let mut tab = AppearanceTab::new(context).await;
            let container = tab.create_ui(tabview).unwrap();
            assert!(!container.is_null());
            assert_eq!(lvgl::lv_tabview_get_tab_count(tabview), 1);

            while guard
                .as_mut()
                .unwrap()
                .with_lvgl(|lvgl| window.pop_event(lvgl))
                .unwrap()
                .is_some()
            {}
            lvgl::lv_obj_send_event(
                tab.dark_mode,
                lvgl::lv_event_code_t_LV_EVENT_VALUE_CHANGED,
                core::ptr::null_mut(),
            );
            let bubbled = guard
                .as_mut()
                .unwrap()
                .with_lvgl(|lvgl| window.pop_event(lvgl))
                .unwrap()
                .unwrap();
            assert_eq!(bubbled.code, EventKind::ValueChanged);
            assert!(bubbled.is_target(tab.dark_mode));

            assert_eq!(lvgl::lv_dropdown_get_selected(tab.primary), 2);
            assert_eq!(lvgl::lv_dropdown_get_selected(tab.secondary), 5);
            assert!(!lvgl::lv_obj_has_state(
                tab.dark_mode,
                lvgl::LV_STATE_CHECKED
            ));
            assert!(
                !handle(
                    Event::new(EventKind::Clicked, tab.dark_mode, None),
                    &mut tab,
                    graphics,
                    &mut guard
                )
                .await
            );

            lvgl::lv_obj_add_state(tab.dark_mode, lvgl::LV_STATE_CHECKED);
            assert!(
                handle(
                    Event::new(EventKind::ValueChanged, tab.dark_mode, None),
                    &mut tab,
                    graphics,
                    &mut guard
                )
                .await
            );
            let palette = *lvgl::lv_theme_shadcn_get_palette(display);
            assert!(palette.dark);
            assert_eq!(Color::from(palette.primary), expected.0);
            assert_eq!(Color::from(palette.secondary), expected.1);

            for (control, selected) in [(tab.primary, 1), (tab.secondary, 3)] {
                lvgl::lv_dropdown_set_selected(control, selected);
                assert!(
                    handle(
                        Event::new(EventKind::ValueChanged, control, None),
                        &mut tab,
                        graphics,
                        &mut guard
                    )
                    .await
                );
            }
            let palette = *lvgl::lv_theme_shadcn_get_palette(display);
            let expected = Appearance {
                is_dark: true,
                primary: 1,
                secondary: 3,
                ..Appearance::default()
            };
            let colors = expected.colors();
            assert_eq!(Color::from(palette.primary), colors.0);
            assert_eq!(Color::from(palette.secondary), colors.1);
            assert_eq!(Color::from(palette.ring), colors.0);
            assert_eq!(
                Color::from(lvgl::lv_obj_get_style_bg_color(button, 0)),
                colors.0
            );
            assert_eq!(
                Color::from(lvgl::lv_obj_get_style_text_color(button, 0)),
                Color::WHITE
            );
            let task = context.task_manager.get_current_task_identifier().await;
            assert_eq!(
                Appearance::load(graphics, context.virtual_file_system, task)
                    .await
                    .unwrap(),
                expected
            );

            // The slider applies brightness while it is dragged, and saves
            // it once released.
            let load = || async {
                Appearance::load(graphics, context.virtual_file_system, task)
                    .await
                    .unwrap()
            };
            assert!(!tab.brightness.is_null());
            assert_eq!(lvgl::lv_slider_get_value(tab.brightness), 100);
            assert_eq!(screen_brightness(), device::screen::BRIGHTNESS_FULL);
            lvgl::lv_obj_add_state(tab.brightness, lvgl::LV_STATE_PRESSED);
            lvgl::lv_slider_set_value(tab.brightness, 40, false);
            assert!(
                handle(
                    Event::new(EventKind::ValueChanged, tab.brightness, None),
                    &mut tab,
                    graphics,
                    &mut guard
                )
                .await
            );
            assert_eq!(screen_brightness(), percent_to_brightness(40));
            assert_eq!(load().await.brightness, device::screen::BRIGHTNESS_FULL);
            lvgl::lv_obj_remove_state(tab.brightness, lvgl::LV_STATE_PRESSED);
            assert!(
                handle(
                    Event::new(EventKind::Released, tab.brightness, None),
                    &mut tab,
                    graphics,
                    &mut guard
                )
                .await
            );
            assert_eq!(load().await.brightness, percent_to_brightness(40));
            // A press lost to a scroll saves like a release.
            lvgl::lv_obj_add_state(tab.brightness, lvgl::LV_STATE_PRESSED);
            lvgl::lv_slider_set_value(tab.brightness, 60, false);
            assert!(
                handle(
                    Event::new(EventKind::ValueChanged, tab.brightness, None),
                    &mut tab,
                    graphics,
                    &mut guard
                )
                .await
            );
            assert_eq!(load().await.brightness, percent_to_brightness(40));
            lvgl::lv_obj_remove_state(tab.brightness, lvgl::LV_STATE_PRESSED);
            assert!(
                handle(
                    Event::new(EventKind::PressLost, tab.brightness, None),
                    &mut tab,
                    graphics,
                    &mut guard
                )
                .await
            );
            assert_eq!(load().await.brightness, percent_to_brightness(60));
            // Keypad steps save at once; the slider stops at the minimum.
            lvgl::lv_slider_set_value(tab.brightness, 0, false);
            assert_eq!(
                lvgl::lv_slider_get_value(tab.brightness),
                i32::from(MINIMUM_BRIGHTNESS_PERCENT)
            );
            assert!(
                handle(
                    Event::new(EventKind::ValueChanged, tab.brightness, None),
                    &mut tab,
                    graphics,
                    &mut guard
                )
                .await
            );
            let minimum = percent_to_brightness(MINIMUM_BRIGHTNESS_PERCENT);
            assert_eq!(screen_brightness(), minimum);
            assert_eq!(load().await.brightness, minimum);
            // Other controls keep the saved brightness.
            lvgl::lv_dropdown_set_selected(tab.primary, 1);
            assert!(
                handle(
                    Event::new(EventKind::ValueChanged, tab.primary, None),
                    &mut tab,
                    graphics,
                    &mut guard
                )
                .await
            );
            assert_eq!(
                load().await,
                Appearance {
                    brightness: minimum,
                    ..expected
                }
            );

            #[cfg(feature = "high-contrast")]
            {
                // Each step changes one switch. A change of the mode keeps the
                // high contrast palette.
                for (control, checked, background) in [
                    (tab.high_contrast, true, Color::BLACK),
                    (tab.dark_mode, false, Color::WHITE),
                    (tab.dark_mode, true, Color::BLACK),
                ] {
                    lvgl::lv_obj_set_state(control, lvgl::LV_STATE_CHECKED, checked);
                    let event = Event::new(EventKind::ValueChanged, control, None);
                    assert!(handle(event, &mut tab, graphics, &mut guard).await);
                    let palette = *lvgl::lv_theme_shadcn_get_palette(display);
                    assert_eq!(Color::from(palette.background), background);
                    assert!(load().await.high_contrast);
                    for dropdown in [tab.primary, tab.secondary] {
                        assert!(lvgl::lv_obj_has_state(
                            dropdown,
                            lvgl::lv_state_t_LV_STATE_DISABLED
                        ));
                    }
                }
                lvgl::lv_obj_remove_state(tab.high_contrast, lvgl::LV_STATE_CHECKED);
                let event = Event::new(EventKind::ValueChanged, tab.high_contrast, None);
                assert!(handle(event, &mut tab, graphics, &mut guard).await);
                let palette = *lvgl::lv_theme_shadcn_get_palette(display);
                assert_eq!(Color::from(palette.primary), load().await.colors().0);
                assert!(!load().await.high_contrast);
                assert!(!lvgl::lv_obj_has_state(
                    tab.primary,
                    lvgl::lv_state_t_LV_STATE_DISABLED
                ));
            }

            #[cfg(feature = "screen_idle")]
            {
                assert_eq!(lvgl::lv_dropdown_get_selected(tab.idle.dim), 0);
                assert_eq!(lvgl::lv_dropdown_get_selected(tab.idle.off), 0);
                for (control, selected) in [(tab.idle.dim, 2), (tab.idle.off, 1)] {
                    lvgl::lv_dropdown_set_selected(control, selected);
                    assert!(
                        handle(
                            Event::new(EventKind::ValueChanged, control, None),
                            &mut tab,
                            graphics,
                            &mut guard
                        )
                        .await
                    );
                }
                let saved = load().await;
                assert_eq!(saved.screen_idle.dim_seconds, 60);
                assert_eq!(saved.screen_idle.off_seconds, 30);
                assert_eq!(saved.brightness, minimum);
            }

            #[cfg(feature = "session-lock")]
            {
                let task_manager = context.task_manager;
                let file_system = context.virtual_file_system;
                let initial_user = task_manager.get_user(task).unwrap();
                let authentication_context = xila::authentication::Context {
                    virtual_file_system: file_system,
                    task_manager,
                    users_manager: context.users_manager,
                    task,
                };
                let user = xila::authentication::user::create_user(
                    &authentication_context,
                    "lock-test",
                    &"a".repeat(8),
                    None,
                )
                .await
                .unwrap();
                file_system.ensure_user_home(task, user).await.unwrap();
                let switch = tab.lock.switch;
                // The last choice is refused: the account has no password then.
                for (selected, stored) in [(true, true), (false, false), (true, false)] {
                    if selected && !stored {
                        let group = context.users_manager.get_user_primary_group(user).unwrap();
                        let record = alloc::format!(
                            r#"{{"version":1,"identifier":{},"name":"lock-test","primary_group":{},"home":"/users/lock-test","hash":"","salt":""}}"#,
                            user.as_u16(),
                            group.as_u16()
                        );
                        xila::virtual_file_system::File::write_to_path(
                            file_system,
                            task,
                            "/system/accounts/users/lock-test",
                            record.as_bytes(),
                        )
                        .await
                        .unwrap();
                    }
                    task_manager.set_user(task, user).unwrap();
                    lvgl::lv_obj_set_state(switch, lvgl::LV_STATE_CHECKED, selected);
                    assert!(
                        handle(
                            Event::new(EventKind::ValueChanged, switch, None),
                            &mut tab,
                            graphics,
                            &mut guard
                        )
                        .await
                    );
                    assert_eq!(crate::session_lock_is_enabled(context, task).await, stored);
                    assert_eq!(
                        lvgl::lv_obj_has_state(switch, lvgl::LV_STATE_CHECKED),
                        stored
                    );
                    task_manager.set_user(task, initial_user).unwrap();
                }
            }

            #[cfg(any(feature = "keyboard-azerty", feature = "keyboard-qwertz"))]
            {
                assert_eq!(lvgl::lv_dropdown_get_selected(tab.keyboard_layout), 0);
                let count = KeyboardLayout::AVAILABLE.len();
                assert!(count > 1);
                assert_eq!(
                    lvgl::lv_dropdown_get_option_count(tab.keyboard_layout) as usize,
                    count + 1
                );
                // The last layout, then "Automatic", then the last layout again,
                // so that the reopened tab has a choice to show.
                for position in [count, 0, count] {
                    lvgl::lv_dropdown_set_selected(tab.keyboard_layout, position as u32);
                    assert!(
                        handle(
                            Event::new(EventKind::ValueChanged, tab.keyboard_layout, None),
                            &mut tab,
                            graphics,
                            &mut guard
                        )
                        .await
                    );
                    assert_eq!(
                        load().await.keyboard_layout,
                        position
                            .checked_sub(1)
                            .map(|index| KeyboardLayout::AVAILABLE[index])
                    );
                }
            }

            let mut reopened = AppearanceTab::new(context).await;
            reopened.create_ui(tabview).unwrap();
            assert_eq!(
                lvgl::lv_slider_get_value(reopened.brightness),
                i32::from(MINIMUM_BRIGHTNESS_PERCENT)
            );
            assert_eq!(lvgl::lv_dropdown_get_selected(reopened.primary), 1);
            assert_eq!(lvgl::lv_dropdown_get_selected(reopened.secondary), 3);
            assert!(lvgl::lv_obj_has_state(
                reopened.dark_mode,
                lvgl::LV_STATE_CHECKED
            ));
            #[cfg(any(feature = "keyboard-azerty", feature = "keyboard-qwertz"))]
            assert_eq!(
                lvgl::lv_dropdown_get_selected(reopened.keyboard_layout) as usize,
                KeyboardLayout::AVAILABLE.len()
            );
            // A build with one layout has no choice. Each row is one child of
            // the page, and the status label is the last one.
            let rows = 3
                + u32::from(cfg!(feature = "high-contrast"))
                + if tab.brightness.is_null() {
                    0
                } else {
                    1 + 2 * u32::from(cfg!(feature = "screen_idle"))
                        + u32::from(cfg!(feature = "session-lock"))
                }
                + u32::from(cfg!(any(
                    feature = "keyboard-azerty",
                    feature = "keyboard-qwertz"
                )));
            assert_eq!(lvgl::lv_obj_get_child_count(container), rows + 1);
            #[cfg(feature = "screen_idle")]
            {
                assert_eq!(lvgl::lv_dropdown_get_selected(reopened.idle.dim), 2);
                assert_eq!(lvgl::lv_dropdown_get_selected(reopened.idle.off), 1);
            }
            // OwnedWindow::drop acquires the graphics lock itself.
            drop(guard);
            core::mem::ManuallyDrop::drop(&mut other);
            core::mem::ManuallyDrop::drop(&mut window);
        }
    }
}
