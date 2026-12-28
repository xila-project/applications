//! Main screen: the connection state of the emulation device, then tabs for
//! the media keys, the shortcut buttons of the active profile, the optional
//! mouse pad and the settings.
//!
//! The buttons are disabled while no computer listens, and a clear message
//! shows when this device has no emulation device node at all.

use core::ffi::CStr;
use std::{
    ffi::CString,
    time::{Duration, Instant},
};

use device::human_interface::{MouseButtons, consumer};
use embedded_i18n::t;
use shortcuts::{
    channel,
    configuration::Settings,
    layout::Layout,
    pointer::{Pad, Scroll},
    profile::{self, Profile, Profiles},
    shortcut::Shortcut,
    storage::{self, Storage},
};
use wasm::*;

use crate::device::Emulation;
use guest_interface::widgets::*;

include!(concat!(env!("OUT_DIR"), "/shortcut_icon.rs"));

const ERROR_COLOR: u32 = 0xEF4444;
const SUCCESS_COLOR: u32 = 0x22C55E;
const MUTED_COLOR: u32 = 0x71717A;
const PAD_COLOR: u32 = 0x27272F;
const PAD_BORDER_COLOR: u32 = 0x52525B;

/// Glyphs of the LVGL icon font.
const SYMBOL_MUTE: &str = "\u{F026}";
const SYMBOL_VOLUME_DOWN: &str = "\u{F027}";
const SYMBOL_VOLUME_UP: &str = "\u{F028}";

/// How often the connection state is polled.
const STATUS_POLL_PERIOD: Duration = Duration::from_millis(1000);
/// Windows narrower than this show two shortcut buttons per row.
const WIDE_MINIMUM_WIDTH: i32 = 400;
/// Width of the scroll strip, in pixels.
const SCROLL_STRIP_WIDTH: i32 = 28;

/// The notice text of an application error.
fn error_text(error: shortcuts::Error) -> String {
    match error {
        shortcuts::Error::Storage => String::from(t!("errors.storage")),
        shortcuts::Error::TooLarge => String::from(t!("errors.too_large")),
        shortcuts::Error::Configuration => String::from(t!("errors.configuration")),
        shortcuts::Error::Profiles => String::from(t!("errors.profiles")),
        shortcuts::Error::Missing => String::from(t!("errors.missing")),
        shortcuts::Error::Busy => String::from(t!("errors.busy")),
        shortcuts::Error::NotConnected => String::from(t!("errors.not_connected")),
        shortcuts::Error::Io => String::from(t!("errors.io")),
        shortcuts::Error::InvalidStatus => String::from(t!("errors.invalid_status")),
    }
}

/// One media button and the consumer usage it sends.
struct MediaButton {
    object: ObjectHandle,
    usage: u16,
}

/// One shortcut button and its parsed shortcut.
struct ShortcutButton {
    object: ObjectHandle,
    shortcut: Shortcut,
}

/// One mouse click button and the buttons it presses.
struct ClickButton {
    object: ObjectHandle,
    buttons: MouseButtons,
}

pub struct Interface {
    window: ObjectHandle,
    status: ObjectHandle,
    notice: ObjectHandle,
    action_notice: ObjectHandle,
    tabs: ObjectHandle,
    media_buttons: Vec<MediaButton>,
    grid: ObjectHandle,
    shortcut_buttons: Vec<ShortcutButton>,
    pad: ObjectHandle,
    scroll_strip: ObjectHandle,
    click_buttons: Vec<ClickButton>,
    profile_dropdown: ObjectHandle,
    layout_dropdown: ObjectHandle,
    mouse_switch: ObjectHandle,
    device: Option<Emulation>,
    storage: Option<Storage>,
    settings: Settings,
    profiles: Profiles,
    pad_state: Pad,
    scroll_state: Scroll,
    connected: bool,
    caps_lock: bool,
    next_poll: Instant,
    close_requested: bool,
    shown_status: String,
    columns: i32,
    /// The persistent start-up notice lines, such as a broken file: they
    /// stay while the action notice below changes with every tap.
    startup_lines: Vec<String>,
    /// Whether the settings file was broken at start, so saving it warns
    /// that it is replaced.
    settings_broken: bool,
    /// The disabled state last applied to the controls, so they are only
    /// touched when the connection state changes or the tabs are rebuilt.
    applied_disabled: Option<bool>,
}

impl Interface {
    pub fn new() -> wasm::Result<Self> {
        unsafe {
            require_graphics(GUEST_MINIMUM_MINOR, FEATURE_GRAPHICS)?;
            let window = window_create()?;
            window_set_icon(window, ICON_TEXT.as_ptr(), ICON_COLOR)?;
            let _ = window_set_caption(window, APPLICATION_NAME.as_ptr(), 0);
            object_set_flex_flow(window, FlexFlow::Column)?;
            object_remove_flag(window, ObjectFlag::Scrollable)?;
            object_set_padding(window, 4)?;
            let columns = if object_get_width(window)? < WIDE_MINIMUM_WIDTH {
                2
            } else {
                3
            };

            let status = label(window, "", FONT_SMALL)?;
            object_set_text_color(status, MUTED_COLOR, 0)?;

            let notice = paragraph(window, "", FONT_SMALL)?;
            object_set_text_color(notice, ERROR_COLOR, 0)?;
            set_hidden(notice, true)?;
            let action_notice = paragraph(window, "", FONT_SMALL)?;
            object_set_text_color(action_notice, ERROR_COLOR, 0)?;
            set_hidden(action_notice, true)?;

            Ok(Self {
                window,
                status,
                notice,
                action_notice,
                tabs: 0,
                media_buttons: Vec::new(),
                grid: 0,
                shortcut_buttons: Vec::new(),
                pad: 0,
                scroll_strip: 0,
                click_buttons: Vec::new(),
                profile_dropdown: 0,
                layout_dropdown: 0,
                mouse_switch: 0,
                device: None,
                storage: Storage::from_environment(),
                settings: Settings::default(),
                profiles: Profiles::default(),
                pad_state: Pad::new(),
                scroll_state: Scroll::new(),
                connected: false,
                caps_lock: false,
                next_poll: Instant::now(),
                close_requested: false,
                shown_status: String::new(),
                columns,
                startup_lines: Vec::new(),
                settings_broken: false,
                applied_disabled: None,
            })
        }
    }

    /// Reads the files, opens the device and builds the tabs.
    fn start(&mut self) -> wasm::Result<()> {
        let mut startup_lines: Vec<String> = Vec::new();
        if let Some(storage) = &self.storage {
            match storage::load_settings(storage) {
                Ok(Some(settings)) => self.settings = settings,
                Ok(None) => (),
                Err(error) => {
                    self.settings_broken = error == shortcuts::Error::Configuration;
                    startup_lines.push(error_text(error));
                }
            }
            match storage::load_profiles(storage, self.settings.layout) {
                Ok(Some(profiles)) => self.profiles = profiles,
                Ok(None) => (),
                // Both broken files are shown, one per line.
                Err(error) => startup_lines.push(error_text(error)),
            }
        }
        // The device node can be absent on a Xila without a human interface
        // lower half: the message says so and the buttons stay disabled.
        match Emulation::open() {
            Ok(device) => {
                self.device = Some(device);
                // Safety net: release everything that might stay pressed.
                if let Some(device) = &mut self.device {
                    let _ = channel::release_all(device);
                }
            }
            Err(shortcuts::Error::Missing) => {
                startup_lines.push(String::from(t!("status.no_device")));
            }
            Err(error) => {
                startup_lines.push(error_text(error));
            }
        }
        self.startup_lines = startup_lines;
        unsafe { self.build_tabs()? };
        self.refresh_notice()?;
        self.poll_status();
        Ok(())
    }

    /// Renders the start-up notice: the persistent lines, then the report of
    /// the profiles file, one per line. Hides the line when there is nothing
    /// to say.
    fn refresh_notice(&mut self) -> wasm::Result<()> {
        let mut lines = self.startup_lines.clone();
        if !self.profiles.invalid.is_empty() {
            let first = &self.profiles.invalid[0];
            lines.push(
                t!(
                    "errors.profiles_ignored",
                    count = self.profiles.invalid.len(),
                    id = first.id.as_str(),
                    profile = first.profile.name().as_str()
                )
                .to_string(),
            );
        }
        for profile in &self.profiles.empty {
            lines.push(t!("errors.profile_empty", profile = profile.name().as_str()).to_string());
        }
        let text = lines.join("\n");
        unsafe {
            set_hidden(self.notice, text.is_empty())?;
            set_text(self.notice, &text)?;
        }
        Ok(())
    }

    /// Shows `text` in the action notice line, or hides the line when empty.
    /// The start-up notice above is not touched.
    fn set_action_notice(&mut self, text: &str) -> wasm::Result<()> {
        unsafe {
            set_hidden(self.action_notice, text.is_empty())?;
            set_text(self.action_notice, text)?;
        }
        Ok(())
    }

    /// Recreates the tab view and every tab. Used at start and when the
    /// mouse pad setting changes the set of pages.
    unsafe fn build_tabs(&mut self) -> wasm::Result<()> {
        unsafe {
            if self.tabs != 0 {
                object_delete(self.tabs)?;
            }
            self.media_buttons.clear();
            self.shortcut_buttons.clear();
            self.click_buttons.clear();
            self.grid = 0;
            self.pad = 0;
            self.scroll_strip = 0;
            self.profile_dropdown = 0;
            self.layout_dropdown = 0;
            self.mouse_switch = 0;
            // The controls are new objects: the connection state is applied
            // to them again.
            self.applied_disabled = None;

            let tabs = tabview_create(self.window)?;
            object_set_width(tabs, percentage(100)?)?;
            object_set_flex_grow(tabs, 1)?;
            self.tabs = tabs;

            self.build_media_tab(t!(c"tabs.media"))?;
            self.build_shortcuts_tab(t!(c"tabs.shortcuts"))?;
            if self.settings.mouse_pad {
                self.build_mouse_tab(t!(c"tabs.mouse"))?;
            }
            self.build_settings_tab(t!(c"tabs.settings"))?;
            self.apply_connection()?;
            Ok(())
        }
    }

    unsafe fn tab(&self, name: &CStr) -> wasm::Result<ObjectHandle> {
        unsafe {
            let tab = tabview_add_tab(self.tabs, name.as_ptr())?;
            object_set_flex_flow(tab, FlexFlow::Column)?;
            object_set_flex_align(tab, FlexAlign::Start, FlexAlign::Center, FlexAlign::Center)?;
            object_set_font(tab, FONT_MEDIUM, 0)?;
            object_set_padding(tab, 6)?;
            Ok(tab)
        }
    }

    /// The media keys page: play/pause, previous, next, stop, volume down,
    /// volume up and mute, as consumer control usages.
    unsafe fn build_media_tab(&mut self, name: &CStr) -> wasm::Result<()> {
        unsafe {
            let tab = self.tab(name)?;
            let row = container(tab)?;
            object_set_width(row, percentage(100)?)?;
            object_set_flex_grow(row, 1)?;
            object_set_flex_flow(row, FlexFlow::RowWrap)?;
            object_set_padding(row, layout::INSET)?;
            object_set_flex_align(row, FlexAlign::Center, FlexAlign::Center, FlexAlign::Center)?;
            object_add_flag(row, ObjectFlag::Scrollable)?;
            let controls: [(&str, u16); 7] = [
                (SYMBOL_PAUSE, consumer::PLAY_PAUSE),
                (SYMBOL_PREVIOUS, consumer::PREVIOUS_TRACK),
                (SYMBOL_NEXT, consumer::NEXT_TRACK),
                (SYMBOL_STOP, consumer::STOP),
                (SYMBOL_VOLUME_DOWN, consumer::VOLUME_DOWN),
                (SYMBOL_VOLUME_UP, consumer::VOLUME_UP),
                (SYMBOL_MUTE, consumer::MUTE),
            ];
            for (symbol, usage) in controls {
                let (object, caption) = labelled_button(row, symbol, OUTLINE)?;
                object_set_font(caption, FONT_LARGE, 0)?;
                object_set_size(object, percentage(22)?, 48)?;
                self.media_buttons.push(MediaButton { object, usage });
            }
            Ok(())
        }
    }

    /// The shortcuts page: a grid of the buttons of the active profile.
    unsafe fn build_shortcuts_tab(&mut self, name: &CStr) -> wasm::Result<()> {
        unsafe {
            let tab = self.tab(name)?;
            let grid = container(tab)?;
            object_set_width(grid, percentage(100)?)?;
            object_set_flex_grow(grid, 1)?;
            object_set_flex_flow(grid, FlexFlow::RowWrap)?;
            object_set_flex_align(grid, FlexAlign::Start, FlexAlign::Start, FlexAlign::Start)?;
            object_add_flag(grid, ObjectFlag::Scrollable)?;
            self.grid = grid;
            self.rebuild_shortcuts()?;
            Ok(())
        }
    }

    /// Recreates the shortcut buttons from the active profile and layout.
    unsafe fn rebuild_shortcuts(&mut self) -> wasm::Result<()> {
        unsafe {
            for button in self.shortcut_buttons.drain(..) {
                object_delete(button.object)?;
            }
            // The layout may have changed: recompute the report of ignored
            // buttons, then compile.
            self.profiles.recheck(self.settings.layout);
            let buttons = self.profiles.buttons(self.settings.profile);
            let compiled = profile::compile(&buttons, self.settings.layout);
            let width = if self.columns == 3 { 31 } else { 48 };
            for button in compiled {
                let object = button_create(self.grid)?;
                object_set_theme_variant(object, OUTLINE)?;
                object_set_width(object, percentage(width)?)?;
                object_set_flex_flow(object, FlexFlow::Column)?;
                object_set_flex_align(
                    object,
                    FlexAlign::Center,
                    FlexAlign::Center,
                    FlexAlign::Center,
                )?;
                let caption = label_create(object)?;
                set_text(caption, &button.label)?;
                object_set_font(caption, FONT_SMALL, 0)?;
                object_set_text_align(caption, TextAlign::Center as u32, 0)?;
                let keys = label_create(object)?;
                let text = button
                    .shortcut
                    .display_text(self.settings.layout, self.settings.profile);
                set_text(keys, &text)?;
                object_set_font(keys, FONT_SMALL, 0)?;
                object_set_text_color(keys, MUTED_COLOR, 0)?;
                object_set_text_align(keys, TextAlign::Center as u32, 0)?;
                self.shortcut_buttons.push(ShortcutButton {
                    object,
                    shortcut: button.shortcut,
                });
            }
            // The buttons are new objects: apply the state to them again.
            self.applied_disabled = None;
            self.apply_connection()?;
            self.refresh_notice()?;
            Ok(())
        }
    }

    /// The mouse pad page: a touch area for relative movement, a scroll
    /// strip, and the left and right click buttons.
    unsafe fn build_mouse_tab(&mut self, name: &CStr) -> wasm::Result<()> {
        unsafe {
            let tab = self.tab(name)?;
            paragraph(tab, t!("mouse.pad_hint"), FONT_SMALL)?;
            let main = flex(tab, FlexFlow::Row)?;
            object_set_flex_grow(main, 1)?;
            object_set_width(main, percentage(100)?)?;

            let pad = object_create(main)?;
            object_set_flex_grow(pad, 1)?;
            object_set_background(pad, PAD_COLOR, 0xFF, 0)?;
            object_set_border(pad, PAD_BORDER_COLOR, 1, 0, 0)?;
            object_set_padding(pad, 4)?;
            object_add_flag(pad, ObjectFlag::Clickable)?;
            object_remove_flag(pad, ObjectFlag::Scrollable)?;
            self.pad = pad;

            let strip = object_create(main)?;
            object_set_width(strip, SCROLL_STRIP_WIDTH)?;
            object_set_background(strip, PAD_COLOR, 0xFF, 0)?;
            object_set_border(strip, PAD_BORDER_COLOR, 1, 0, 0)?;
            object_add_flag(strip, ObjectFlag::Clickable)?;
            object_remove_flag(strip, ObjectFlag::Scrollable)?;
            self.scroll_strip = strip;

            let clicks = flex(tab, FlexFlow::Row)?;
            object_set_width(clicks, percentage(100)?)?;
            let (left, _) = labelled_button(clicks, t!("mouse.left_click"), PRIMARY)?;
            let (right, _) = labelled_button(clicks, t!("mouse.right_click"), OUTLINE)?;
            self.click_buttons.push(ClickButton {
                object: left,
                buttons: MouseButtons::LEFT,
            });
            self.click_buttons.push(ClickButton {
                object: right,
                buttons: MouseButtons::RIGHT,
            });
            paragraph(tab, t!("mouse.scroll_hint"), FONT_SMALL)?;
            Ok(())
        }
    }

    /// The settings page: the profile of the computer, the keyboard layout
    /// and the mouse pad switch.
    unsafe fn build_settings_tab(&mut self, name: &CStr) -> wasm::Result<()> {
        unsafe {
            let tab = self.tab(name)?;
            object_set_flex_align(tab, FlexAlign::Start, FlexAlign::Start, FlexAlign::Start)?;

            let profile_row = flex(tab, FlexFlow::Row)?;
            let profile_label = label(profile_row, t!("settings.computer"), FONT_MEDIUM)?;
            object_set_width(profile_label, 0)?;
            object_set_flex_grow(profile_label, 1)?;
            let profile_dropdown = dropdown_create(profile_row)?;
            let options = [
                String::from(t!("settings.windows")),
                String::from(t!("settings.macos")),
                String::from(t!("settings.gnome")),
            ];
            let options = CString::new(options.join("\n")).map_err(|_| -1)?;
            dropdown_set_options(profile_dropdown, options.as_ptr())?;
            let selected = Profile::ALL
                .iter()
                .position(|profile| *profile == self.settings.profile)
                .unwrap_or(0) as u32;
            dropdown_set_selected(profile_dropdown, selected)?;
            self.profile_dropdown = profile_dropdown;

            let layout_row = flex(tab, FlexFlow::Row)?;
            let layout_label = label(layout_row, t!("settings.keyboard_layout"), FONT_MEDIUM)?;
            object_set_width(layout_label, 0)?;
            object_set_flex_grow(layout_label, 1)?;
            let layout_dropdown = dropdown_create(layout_row)?;
            let options = [
                String::from(t!("settings.qwerty")),
                String::from(t!("settings.azerty")),
                String::from(t!("settings.qwertz")),
            ];
            let options = CString::new(options.join("\n")).map_err(|_| -1)?;
            dropdown_set_options(layout_dropdown, options.as_ptr())?;
            let selected = Layout::ALL
                .iter()
                .position(|layout| *layout == self.settings.layout)
                .unwrap_or(0) as u32;
            dropdown_set_selected(layout_dropdown, selected)?;
            self.layout_dropdown = layout_dropdown;

            let mouse_row = flex(tab, FlexFlow::Row)?;
            let mouse_label = label(mouse_row, t!("settings.mouse_pad"), FONT_MEDIUM)?;
            object_set_width(mouse_label, 0)?;
            object_set_flex_grow(mouse_label, 1)?;
            let mouse_switch = switch_create(mouse_row)?;
            if self.settings.mouse_pad {
                object_add_state(mouse_switch, STATE_CHECKED)?;
            }
            self.mouse_switch = mouse_switch;
            Ok(())
        }
    }

    /// Asks the device for the connection state and updates the status line.
    fn poll_status(&mut self) {
        self.next_poll = Instant::now() + STATUS_POLL_PERIOD;
        let Some(device) = &mut self.device else {
            return;
        };
        match channel::query_status(device) {
            Ok(status) => {
                self.connected = status.connected;
                self.caps_lock = status.caps_lock();
                let _ = unsafe { self.apply_connection() };
                let _ = self.update_status();
            }
            Err(_) => {
                self.connected = false;
                let _ = unsafe { self.apply_connection() };
                let _ = self.update_status();
            }
        }
    }

    /// Enables or disables every control with the connection state. The
    /// objects are only touched when the state changes or the tabs were
    /// rebuilt, not on every poll.
    unsafe fn apply_connection(&mut self) -> wasm::Result<()> {
        unsafe {
            let disabled = !self.connected || self.device.is_none();
            if self.applied_disabled == Some(disabled) {
                return Ok(());
            }
            let state = if disabled { STATE_DISABLED } else { 0 };
            for object in self
                .media_buttons
                .iter()
                .map(|button| button.object)
                .chain(self.shortcut_buttons.iter().map(|button| button.object))
                .chain(self.click_buttons.iter().map(|button| button.object))
                .chain([self.pad, self.scroll_strip])
            {
                if object == 0 {
                    continue;
                }
                if disabled {
                    object_add_state(object, state)?;
                } else {
                    object_remove_state(object, state)?;
                }
            }
            self.applied_disabled = Some(disabled);
            Ok(())
        }
    }

    /// The status line: the connection state, and the caps lock
    /// indicator when the computer reports it.
    fn update_status(&mut self) -> wasm::Result<()> {
        let (text, color) = if self.device.is_none() {
            (String::new(), MUTED_COLOR)
        } else if self.connected {
            let mut text = String::from(t!("status.connected"));
            if self.caps_lock {
                text.push_str(", ");
                text.push_str(&String::from(t!("status.caps_lock")));
            }
            (text, SUCCESS_COLOR)
        } else {
            (String::from(t!("status.not_connected")), ERROR_COLOR)
        };
        if text != self.shown_status {
            unsafe {
                set_text(self.status, &text)?;
                object_set_text_color(self.status, color, 0)?;
            }
            self.shown_status = text;
        }
        Ok(())
    }

    /// Sends one action to the device, showing its result in the action
    /// notice line, which a successful action clears again. The start-up
    /// notice is kept as it is.
    fn act(&mut self, action: impl FnOnce(&mut Emulation) -> shortcuts::Result<()>) {
        let Some(device) = &mut self.device else {
            return;
        };
        match action(device) {
            Ok(()) => {
                let _ = self.set_action_notice("");
            }
            Err(error) => {
                let _ = self.set_action_notice(&error_text(error));
            }
        }
    }

    fn handle(&mut self, event: EventRecord) -> wasm::Result<()> {
        let EventRecord {
            kind: code,
            target,
            flags,
            x,
            y,
            ..
        } = event;
        if code == EventCode::Clicked as u32 {
            if let Some(button) = self.media_buttons.iter().find(|b| b.object == target) {
                let usage = button.usage;
                self.act(|device| channel::tap_consumer(device, usage));
                return Ok(());
            }
            if let Some(button) = self
                .shortcut_buttons
                .iter()
                .find(|b| b.object == target)
                .map(|b| b.shortcut.clone())
            {
                self.act(|device| button.tap(device));
                return Ok(());
            }
            if let Some(button) = self.click_buttons.iter().find(|b| b.object == target) {
                let buttons = button.buttons;
                self.act(|device| channel::mouse_click(device, buttons));
                return Ok(());
            }
            return Ok(());
        }
        if code == EventCode::ValueChanged as u32 {
            if target == self.profile_dropdown {
                let selected = unsafe { dropdown_get_selected(self.profile_dropdown)? } as usize;
                if let Some(&profile) = Profile::ALL.get(selected) {
                    self.settings.profile = profile;
                    self.save_settings();
                    unsafe { self.rebuild_shortcuts()? };
                }
                return Ok(());
            }
            if target == self.layout_dropdown {
                let selected = unsafe { dropdown_get_selected(self.layout_dropdown)? } as usize;
                if let Some(&layout) = Layout::ALL.get(selected) {
                    self.settings.layout = layout;
                    self.save_settings();
                    unsafe { self.rebuild_shortcuts()? };
                }
                return Ok(());
            }
            if target == self.mouse_switch {
                let state = unsafe { object_get_state(self.mouse_switch)? };
                self.settings.mouse_pad = state & STATE_CHECKED != 0;
                self.save_settings();
                unsafe { self.build_tabs()? };
                return Ok(());
            }
            return Ok(());
        }
        // Pointer events on the mouse pad and the scroll strip.
        if target == self.pad {
            if flags & EVENT_HAS_POINTER != 0 && code == EventCode::Pressed as u32 {
                self.pad_state.press(x, y);
            } else if flags & EVENT_HAS_POINTER != 0 && code == EventCode::Pressing as u32 {
                let (dx, dy) = self.pad_state.drag(x, y);
                if dx != 0 || dy != 0 {
                    self.act(|device| channel::mouse_move(device, MouseButtons::NONE, dx, dy));
                }
            } else if code == EventCode::Released as u32 || code == EventCode::PressLost as u32 {
                self.pad_state.release();
            }
            return Ok(());
        }
        if target == self.scroll_strip {
            if flags & EVENT_HAS_POINTER != 0 && code == EventCode::Pressed as u32 {
                self.scroll_state.press(y);
            } else if flags & EVENT_HAS_POINTER != 0 && code == EventCode::Pressing as u32 {
                let wheel = self.scroll_state.drag(y);
                if wheel != 0 {
                    self.act(|device| channel::mouse_scroll(device, wheel));
                }
            } else if code == EventCode::Released as u32 || code == EventCode::PressLost as u32 {
                self.scroll_state.release();
            }
        }
        Ok(())
    }

    fn save_settings(&mut self) {
        if let Some(storage) = &self.storage
            && storage::save_settings(storage, &self.settings).is_ok()
            && self.settings_broken
        {
            // The broken file was replaced: the start-up line that reported
            // it now says so, and stays visible.
            self.settings_broken = false;
            let invalid = error_text(shortcuts::Error::Configuration);
            let replaced = String::from(t!("errors.configuration_replaced"));
            match self.startup_lines.iter_mut().find(|line| **line == invalid) {
                Some(line) => *line = replaced,
                None => self.startup_lines.push(replaced),
            }
            let _ = self.refresh_notice();
        }
    }

    pub fn run(&mut self) -> wasm::Result<()> {
        self.start()?;
        loop {
            if self.close_requested {
                // Safety net: release everything before leaving.
                if let Some(device) = &mut self.device {
                    let _ = channel::release_all(device);
                }
                unsafe { object_delete(self.window)? };
                return Ok(());
            }
            // Bound the work per turn even if an input device floods the
            // window queue.
            let mut queue_empty = false;
            for _ in 0..32 {
                let Some(event) = next_window_event(self.window)? else {
                    queue_empty = true;
                    break;
                };
                if event.kind == EVENT_CLOSE_REQUESTED {
                    self.close_requested = true;
                    break;
                }
                self.handle(event)?;
                if self.close_requested {
                    break;
                }
            }
            if self.close_requested {
                continue;
            }
            if Instant::now() >= self.next_poll {
                self.poll_status();
            }
            if queue_empty {
                let timeout = if self.device.is_some() {
                    self.next_poll
                        .saturating_duration_since(Instant::now())
                        .as_millis()
                        .min(u128::from(u32::MAX)) as u32
                } else {
                    WAIT_WITHOUT_TIME_LIMIT
                };
                if timeout != 0 {
                    wait_window_event(self.window, timeout)?;
                }
            }
        }
    }
}
