use clock::{
    Alarm, AlarmAlert, Settings, Stopwatch, TimeZone, Timer,
    date::{DECADE_COUNT, Day, FIRST_DECADE},
    join_duration, remaining_permille, split_duration,
    storage::Store,
    zone_from_environment,
};
use embedded_i18n::t;
use std::{
    ffi::{CStr, CString},
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use wasm::*;

include!(concat!(env!("OUT_DIR"), "/shortcut_icon.rs"));

/// shadcn button variants, numbered as `lv_theme_shadcn_variant_t`.
const PRIMARY: u32 = 0;
const OUTLINE: u32 = 2;
const GHOST: u32 = 3;
const DESTRUCTIVE: u32 = 4;

const FONT_SMALL: u32 = 0;
const FONT_MEDIUM: u32 = 1;
const FONT_LARGE: u32 = 2;
const FONT_EXTRA_LARGE: u32 = 3;

const TAB_STOPWATCH: u32 = 2;

/// Windows narrower or shorter than this use the compact arrangement.
const WIDE_MINIMUM_WIDTH: i32 = 560;
const WIDE_MINIMUM_HEIGHT: i32 = 360;

#[derive(Clone, Copy)]
enum Action {
    AlarmDay(usize),
    AlarmSave,
    AlarmDisable,
    AlarmDelete,
    StopwatchToggle,
    Lap,
    StopwatchReset,
    TimerStart,
    TimerToggle,
    TimerRestart,
    TimerCancel,
    Snooze,
    Dismiss,
    PickDate,
    PickToday,
    ClosePicker,
}

/// Labels whose text is refreshed by `render`, indexed into `rendered`.
#[derive(Clone, Copy)]
enum Text {
    Alert,
    Time,
    Date,
    RepublicanDate,
    AlarmStatus,
    Stopwatch,
    Laps,
    TimerRemaining,
    TimerDuration,
}
const TEXT_COUNT: usize = 9;

/// Only the fonts of French builds have all the letters of the French names.
const FRENCH_LETTERS: bool = matches!(embedded_i18n::locale!().as_bytes(), b"fr");

/// The date picker. It exists only while it is open, because its rollers use
/// memory in the host.
struct DatePicker {
    panel: ObjectHandle,
    /// Day, month, decade and last digit of the year.
    rollers: [ObjectHandle; 4],
    result: ObjectHandle,
    republican_switch: Option<ObjectHandle>,
    /// The day of `result`.
    shown: Option<Day>,
}

struct Interface {
    window: ObjectHandle,
    tabs: ObjectHandle,
    compact: bool,
    /// Seconds ring around the time (wide windows only).
    clock_ring: ObjectHandle,
    clock_tab: ObjectHandle,
    /// The objects of the Clock tab that the date picker replaces.
    clock_view: Vec<ObjectHandle>,
    picker: Option<DatePicker>,
    /// The local day of the Republican date on the screen, so that the date is
    /// converted once for each day.
    republican_day: Option<i64>,
    laps_card: ObjectHandle,
    controls: Vec<(ObjectHandle, Action)>,
    texts: [ObjectHandle; TEXT_COUNT],
    rendered: [String; TEXT_COUNT],
    banner: ObjectHandle,
    snooze: ObjectHandle,
    format_switch: ObjectHandle,
    alarm_hour: ObjectHandle,
    alarm_minute: ObjectHandle,
    days: [ObjectHandle; 7],
    selected_days: [bool; 7],
    timer_picker: ObjectHandle,
    timer_rollers: [ObjectHandle; 3],
    timer_ring: ObjectHandle,
    timer_idle_actions: ObjectHandle,
    timer_active_actions: ObjectHandle,
    /// Cached visibility, so `render` only touches objects that change.
    shown: Shown,
    settings: Settings,
    store: Option<Store>,
    persistence_error: bool,
    save_pending: bool,
    watch: Stopwatch,
    timer: Timer,
    alarm_alert: AlarmAlert,
    /// The time zone from `TZ`, read once at start.
    zone: TimeZone,
}

/// The current UTC time since the Unix epoch, if the host has one.
fn wall_duration_now() -> Option<core::time::Duration> {
    SystemTime::now().duration_since(UNIX_EPOCH).ok()
}

/// The current UTC time in seconds, if the host has one.
fn wall_now() -> Option<u64> {
    wall_duration_now().map(|value| value.as_secs())
}

/// A date time formatter for the locale, shifted to the local time of `zone`
/// at `utc`.
fn local_formatter(zone: &TimeZone, utc: i64) -> embedded_i18n::DateTimeFormatter {
    embedded_i18n::DateTimeFormatter::new(embedded_i18n::date_time_locale(embedded_i18n::locale!()))
        .with_utc_offset(zone.offset_at(utc))
}

#[derive(Default, PartialEq, Eq, Clone, Copy)]
struct Shown {
    banner: Option<bool>,
    snooze: Option<bool>,
    timer_active: Option<bool>,
    laps: Option<bool>,
    republican_date: Option<bool>,
}

pub fn run() -> wasm::Result<()> {
    // The native epoch is supplied through WASI's monotonic clock.
    let epoch = Instant::now();
    let mut ui = unsafe { Interface::new()? };
    let mut rendered_wall: Option<Option<u64>> = None;
    let mut rendered_stopwatch_tenth: Option<u64> = None;
    let mut last_unavailable_wall_check: Option<u64> = None;
    let mut alarm_sound = clock::sound::AlarmSound::default();
    loop {
        let now = epoch.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        let wall = wall_now();
        let mut dirty = ui.tick(now, wall);
        let mut queue_empty = false;
        // Bound work per turn even if an input device floods the window queue.
        for _ in 0..32 {
            let Some(EventRecord {
                kind: code, target, ..
            }) = next_window_event(ui.window)?
            else {
                queue_empty = true;
                break;
            };
            if code == EVENT_CLOSE_REQUESTED {
                // Never drop a change made just before closing.
                ui.flush_save();
                unsafe {
                    object_delete(ui.window)?;
                }
                return Ok(());
            }
            if code == EventCode::Clicked as u32
                && let Some((_, action)) = ui
                    .controls
                    .iter()
                    .find(|(object, _)| *object == target)
                    .copied()
            {
                unsafe {
                    ui.act(action, now, wall)?;
                }
                dirty = true;
            }
            if code == EventCode::ValueChanged as u32 {
                if target == ui.format_switch {
                    let state = unsafe { object_get_state(ui.format_switch)? };
                    ui.settings.twelve_hour = state & STATE_CHECKED != 0;
                    ui.persist();
                }
                if let Some(picker) = &ui.picker
                    && Some(target) == picker.republican_switch
                {
                    let state = unsafe { object_get_state(target)? };
                    ui.settings.republican_date = state & STATE_CHECKED != 0;
                    ui.persist();
                }
                dirty = true;
            }
        }
        let visible_stopwatch =
            unsafe { tabview_get_tab_active(ui.tabs)? } == TAB_STOPWATCH && ui.watch.is_running();
        let stopwatch_tenth = visible_stopwatch.then(|| ui.watch.elapsed(now) / 100);
        let wall_changed = rendered_wall != Some(wall)
            || (wall.is_none()
                && last_unavailable_wall_check.is_none_or(|last| now.saturating_sub(last) >= 1000));
        let stopwatch_changed = visible_stopwatch && rendered_stopwatch_tenth != stopwatch_tenth;
        if dirty || wall_changed || stopwatch_changed {
            unsafe {
                ui.render(now, wall)?;
            }
            rendered_wall = Some(wall);
            rendered_stopwatch_tenth = stopwatch_tenth;
            last_unavailable_wall_check = wall.is_none().then_some(now);
        }
        if ui.save_pending {
            let failed = ui.persistence_error;
            ui.flush_save();
            if ui.persistence_error != failed {
                // Show or clear the save error banner right away.
                unsafe { ui.render(now, wall)? };
            }
        }
        alarm_sound.update(ui.alarm_alert.is_ringing() || ui.timer.finished());
        if queue_empty {
            // A ringing tone needs short turns to keep the audio queue filled.
            let timeout = if alarm_sound.is_active() {
                5
            } else {
                let after = epoch.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
                let wall_wait = match wall_duration_now() {
                    Some(duration) if Some(Some(duration.as_secs())) != rendered_wall => 0,
                    Some(duration) => 1000 - u64::from(duration.subsec_millis()),
                    None => 1000u64.saturating_sub(
                        after.saturating_sub(last_unavailable_wall_check.unwrap_or(after)),
                    ),
                };
                let stopwatch_wait = if visible_stopwatch {
                    let elapsed = ui.watch.elapsed(after);
                    if Some(elapsed / 100) != rendered_stopwatch_tenth {
                        0
                    } else {
                        100 - (elapsed % 100)
                    }
                } else {
                    u64::MAX
                };
                let timer_wait = if ui.timer.is_running() {
                    ui.timer.remaining(after)
                } else {
                    u64::MAX
                };
                wall_wait
                    .min(stopwatch_wait)
                    .min(timer_wait)
                    .min(u64::from(u32::MAX)) as u32
            };
            if timeout != 0 {
                wait_window_event(ui.window, timeout)?;
            }
        }
    }
}

/// Roller options `00` to `count - 1`, one per line.
fn two_digit_options(count: u32) -> CString {
    let options = (0..count)
        .map(|value| format!("{value:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    CString::new(options).expect("digits contain no NUL")
}

impl Interface {
    unsafe fn new() -> wasm::Result<Self> {
        unsafe {
            let (store, settings, persistence_error) =
                match std::env::var("XILA_APPLICATION_CONFIGURATION") {
                    Ok(directory) => match Store::load(&directory) {
                        Ok((store, settings)) => (Some(store), settings, false),
                        Err(error) => {
                            eprintln!("Clock settings unavailable: {error}");
                            (None, Settings::default(), true)
                        }
                    },
                    Err(error) => {
                        eprintln!("Clock settings directory unavailable: {error}");
                        (None, Settings::default(), true)
                    }
                };
            let zone = zone_from_environment(std::env::var("TZ").ok().as_deref());
            let mut settings = settings;
            // The time zone may have changed since the alarm was scheduled.
            if let (Some(alarm), Some(wall)) = (settings.alarm.as_mut(), wall_now()) {
                alarm.reschedule(wall, &zone);
            }
            require_graphics(GUEST_MINIMUM_MINOR, FEATURE_GRAPHICS)?;
            let window = window_create()?;
            // Ensure a partially constructed window is released on FFI failure.
            match Self::build(window, store, settings, persistence_error, zone) {
                Ok(ui) => Ok(ui),
                Err(error) => {
                    let _ = object_delete(window);
                    Err(error)
                }
            }
        }
    }

    unsafe fn build(
        window: ObjectHandle,
        store: Option<Store>,
        settings: Settings,
        persistence_error: bool,
        zone: TimeZone,
    ) -> wasm::Result<Self> {
        unsafe {
            object_set_flex_flow(window, FlexFlow::Column)?;
            object_set_padding(window, 6)?;
            object_remove_flag(window, ObjectFlag::Scrollable)?;
            window_set_icon(window, ICON_TEXT.as_ptr(), ICON_COLOR)?;
            let _ = window_set_caption(window, APPLICATION_NAME.as_ptr(), 0);
            let mut ui = Self {
                window,
                tabs: 0,
                compact: false,
                clock_ring: 0,
                clock_tab: 0,
                clock_view: Vec::with_capacity(5),
                picker: None,
                republican_day: None,
                laps_card: 0,
                controls: Vec::with_capacity(24),
                texts: [0; TEXT_COUNT],
                rendered: core::array::from_fn(|_| String::new()),
                banner: 0,
                snooze: 0,
                format_switch: 0,
                alarm_hour: 0,
                alarm_minute: 0,
                days: [0; 7],
                selected_days: core::array::from_fn(|index| {
                    settings
                        .alarm
                        .is_some_and(|alarm| alarm.weekdays & (1 << index) != 0)
                }),
                timer_picker: 0,
                timer_rollers: [0; 3],
                timer_ring: 0,
                timer_idle_actions: 0,
                timer_active_actions: 0,
                shown: Shown::default(),
                settings,
                store,
                persistence_error,
                save_pending: false,
                watch: Stopwatch::default(),
                timer: Timer::default(),
                alarm_alert: AlarmAlert::default(),
                zone,
            };

            // Alert banner: only shown while something needs attention.
            let banner = card_create(window)?;
            object_set_width(banner, percentage(100)?)?;
            object_set_height(banner, size_content())?;
            object_set_flex_flow(banner, FlexFlow::RowWrap)?;
            object_set_flex_align(banner, FlexAlign::End, FlexAlign::Center, FlexAlign::Center)?;
            object_set_padding(banner, 6)?;
            object_remove_flag(banner, ObjectFlag::Scrollable)?;
            object_add_flag(banner, ObjectFlag::Hidden)?;
            ui.banner = banner;
            let alert = ui.label(banner, "", FONT_LARGE)?;
            object_set_width(alert, 0)?;
            object_set_flex_grow(alert, 1)?;
            object_set_min_max_size(alert, 120, 16_384, 0, 16_384, 0)?;
            ui.texts[Text::Alert as usize] = alert;
            ui.snooze = ui.button(
                banner,
                t!(c"alerts.snooze_five_minutes"),
                OUTLINE,
                Action::Snooze,
            )?;
            ui.button(banner, t!(c"alerts.dismiss"), PRIMARY, Action::Dismiss)?;

            object_update_layout(window)?;
            ui.compact = object_get_width(window)? < WIDE_MINIMUM_WIDTH
                || object_get_height(window)? < WIDE_MINIMUM_HEIGHT;

            let tabs = tabview_create(window)?;
            object_set_width(tabs, percentage(100)?)?;
            object_set_flex_grow(tabs, 1)?;
            if ui.compact {
                // Smaller tab titles keep all four tabs on a 320 px screen;
                // each tab page restores the normal font for its content.
                object_set_font(tabs, FONT_SMALL, 0)?;
            }
            ui.tabs = tabs;
            ui.build_clock_tab()?;
            ui.build_alarm_tab()?;
            ui.build_stopwatch_tab()?;
            ui.build_timer_tab()?;
            Ok(ui)
        }
    }

    unsafe fn build_clock_tab(&mut self) -> wasm::Result<()> {
        unsafe {
            let tab = self.tab(t!(c"tabs.clock"))?;
            self.clock_tab = tab;
            if self.compact {
                let time = self.centered(tab, FONT_EXTRA_LARGE)?;
                let date = self.date_button(tab, FONT_LARGE)?;
                let republican = self.centered(tab, FONT_MEDIUM)?;
                self.texts[Text::Time as usize] = time;
                self.texts[Text::RepublicanDate as usize] = republican;
                self.clock_view.extend([time, date]);
            } else {
                // A seconds ring frames the time like a watch face.
                let ring = Self::ring(tab, 280, 60)?;
                let time = self.label(ring, "", FONT_EXTRA_LARGE)?;
                object_align(time, Align::Center, 0, -20)?;
                let date = self.date_button(ring, FONT_MEDIUM)?;
                object_align(date, Align::Center, 0, 20)?;
                let republican = self.label(ring, "", FONT_SMALL)?;
                object_align(republican, Align::Center, 0, 52)?;
                self.texts[Text::Time as usize] = time;
                self.texts[Text::RepublicanDate as usize] = republican;
                self.clock_ring = ring;
                self.clock_view.push(ring);
            }
            let note = self.centered(tab, FONT_SMALL)?;
            Self::text(note, t!("clock.instructions.local_time"))?;

            let format_row = self.row(tab)?;
            let format_label = label_create(format_row)?;
            label_set_text(
                format_label,
                t!(c"clock.controls.toggle_hour_format").as_ptr(),
            )?;
            let format_switch = switch_create(format_row)?;
            if self.settings.twelve_hour {
                object_add_state(format_switch, STATE_CHECKED)?;
            }
            self.format_switch = format_switch;
            self.clock_view.extend([note, format_row]);
            Ok(())
        }
    }

    /// The date is a button that opens the date picker.
    unsafe fn date_button(
        &mut self,
        parent: ObjectHandle,
        font: u32,
    ) -> wasm::Result<ObjectHandle> {
        unsafe {
            let button = self.button(parent, c"", GHOST, Action::PickDate)?;
            let label = self.label(button, "", font)?;
            object_align(label, Align::Center, 0, 0)?;
            self.texts[Text::Date as usize] = label;
            Ok(button)
        }
    }

    unsafe fn open_picker(&mut self, today: Option<Day>) -> wasm::Result<()> {
        unsafe {
            if self.picker.is_some() {
                return Ok(());
            }
            for object in &self.clock_view {
                Self::set_hidden(*object, true)?;
            }
            // The picker can be higher than the tab, which then scrolls from the top.
            Self::align_tab(self.clock_tab, FlexAlign::Start)?;
            let panel = self.row(self.clock_tab)?;
            object_set_padding(panel, 0)?;
            let day = today.unwrap_or(Day {
                year: 1970,
                month: 1,
                day: 1,
            });
            let formatter = local_formatter(&zone_from_environment(None), 0);
            let months = (1..=12).map(|month| {
                let mut name = String::new();
                let first = Day {
                    year: 1970,
                    month,
                    day: 1,
                };
                let _ = formatter.write(&mut name, first.noon(), "%b");
                name
            });
            let options = [
                (1..=31).map(|day| day.to_string()).collect::<Vec<_>>(),
                months.collect(),
                (FIRST_DECADE..FIRST_DECADE + DECADE_COUNT)
                    .map(|decade| decade.to_string())
                    .collect(),
                (0..10).map(|digit| digit.to_string()).collect(),
            ];
            let row = self.row(panel)?;
            let mut rollers = [0; 4];
            for ((roller, options), selected) in rollers.iter_mut().zip(options).zip(day.rollers())
            {
                let options = CString::new(options.join("\n")).map_err(|_| -1)?;
                *roller = self.roller(row, &options, selected, false)?;
            }
            let result = self.centered(panel, FONT_MEDIUM)?;
            let actions = self.row(panel)?;
            self.button(
                actions,
                t!(c"clock.controls.today"),
                OUTLINE,
                Action::PickToday,
            )?;
            self.button(
                actions,
                t!(c"clock.controls.close"),
                PRIMARY,
                Action::ClosePicker,
            )?;
            let mut republican_switch = None;
            if cfg!(feature = "republican_calendar") {
                let row = self.row(panel)?;
                let label = label_create(row)?;
                label_set_text(label, t!(c"clock.controls.show_republican_date").as_ptr())?;
                let switch = switch_create(row)?;
                if self.settings.republican_date {
                    object_add_state(switch, STATE_CHECKED)?;
                }
                republican_switch = Some(switch);
            }
            self.picker = Some(DatePicker {
                panel,
                rollers,
                result,
                republican_switch,
                shown: None,
            });
            Ok(())
        }
    }

    unsafe fn close_picker(&mut self) -> wasm::Result<()> {
        if let Some(picker) = self.picker.take() {
            self.controls
                .retain(|(_, action)| !matches!(action, Action::PickToday | Action::ClosePicker));
            unsafe {
                object_delete(picker.panel)?;
                for object in &self.clock_view {
                    Self::set_hidden(*object, false)?;
                }
                Self::align_tab(self.clock_tab, self.tab_alignment())?;
            }
        }
        Ok(())
    }

    /// Shows the selected day. A day after the end of the month moves back to
    /// the last day.
    unsafe fn render_picker(&mut self) -> wasm::Result<()> {
        let Some(picker) = &mut self.picker else {
            return Ok(());
        };
        let mut selected = [0; 4];
        for (value, roller) in selected.iter_mut().zip(picker.rollers) {
            *value = unsafe { roller_get_selected(roller)? };
        }
        let day = Day::from_rollers(selected);
        if day.rollers()[0] != selected[0] {
            unsafe { roller_set_selected(picker.rollers[0], day.rollers()[0], AnimEnable::Off)? };
        }
        if picker.shown != Some(day) {
            picker.shown = Some(day);
            let mut text = String::new();
            let _ = local_formatter(&zone_from_environment(None), 0).write(
                &mut text,
                day.noon(),
                "%a %d %b %Y",
            );
            if let Some(republican) = day.republican(FRENCH_LETTERS) {
                text.push('\n');
                text.push_str(&republican);
            }
            unsafe { Self::text(picker.result, &text)? };
        }
        Ok(())
    }

    fn local_seconds(&self, wall: Option<u64>) -> Option<i64> {
        let wall = i64::try_from(wall?).ok()?;
        Some(wall + i64::from(self.zone.offset_at(wall)))
    }

    /// Today in the time zone of the guest.
    fn today(&self, wall: Option<u64>) -> Option<Day> {
        Day::from_local_seconds(self.local_seconds(wall)?)
    }

    unsafe fn build_alarm_tab(&mut self) -> wasm::Result<()> {
        unsafe {
            let tab = self.tab(t!(c"tabs.alarm"))?;
            let picker = self.row(tab)?;
            let (hour, minute) = self
                .settings
                .alarm
                .map_or((7, 0), |alarm| (alarm.hour, alarm.minute));
            self.alarm_hour = self.roller(picker, &two_digit_options(24), u32::from(hour), true)?;
            self.label(picker, ":", FONT_LARGE)?;
            self.alarm_minute =
                self.roller(picker, &two_digit_options(60), u32::from(minute), true)?;
            let abbreviation = wall_now()
                .and_then(|wall| i64::try_from(wall).ok())
                .map_or("UTC", |wall| self.zone.from_utc(wall).abbreviation);
            let abbreviation = String::from(abbreviation);
            self.label(picker, &abbreviation, FONT_SMALL)?;

            // Weekday chips: filled when selected, outlined otherwise.
            let days = self.row(tab)?;
            let names = [
                t!(c"alarm.weekdays.monday"),
                t!(c"alarm.weekdays.tuesday"),
                t!(c"alarm.weekdays.wednesday"),
                t!(c"alarm.weekdays.thursday"),
                t!(c"alarm.weekdays.friday"),
                t!(c"alarm.weekdays.saturday"),
                t!(c"alarm.weekdays.sunday"),
            ];
            for (index, name) in names.iter().enumerate() {
                let variant = if self.selected_days[index] {
                    PRIMARY
                } else {
                    OUTLINE
                };
                self.days[index] = self.button(days, name, variant, Action::AlarmDay(index))?;
            }

            self.texts[Text::AlarmStatus as usize] = self.centered(tab, FONT_SMALL)?;
            let actions = self.row(tab)?;
            self.button(
                actions,
                t!(c"alarm.controls.save_and_enable"),
                PRIMARY,
                Action::AlarmSave,
            )?;
            self.button(
                actions,
                t!(c"alarm.controls.disable"),
                OUTLINE,
                Action::AlarmDisable,
            )?;
            self.button(
                actions,
                t!(c"alarm.controls.delete"),
                DESTRUCTIVE,
                Action::AlarmDelete,
            )?;
            let note = self.centered(tab, FONT_SMALL)?;
            Self::text(
                note,
                &format!(
                    "{}\n{}",
                    t!("alarm.instructions.repeat_days_local"),
                    t!("alerts.instructions")
                ),
            )?;
            Ok(())
        }
    }

    unsafe fn build_stopwatch_tab(&mut self) -> wasm::Result<()> {
        unsafe {
            let tab = self.tab(t!(c"tabs.stopwatch"))?;
            // Laps grow below the readout, so this tab starts at the top.
            object_set_flex_align(tab, FlexAlign::Start, FlexAlign::Center, FlexAlign::Center)?;
            self.texts[Text::Stopwatch as usize] = self.centered(tab, FONT_EXTRA_LARGE)?;
            let actions = self.row(tab)?;
            self.button(
                actions,
                t!(c"stopwatch.controls.toggle_pause"),
                PRIMARY,
                Action::StopwatchToggle,
            )?;
            self.button(
                actions,
                t!(c"stopwatch.controls.record_lap"),
                OUTLINE,
                Action::Lap,
            )?;
            self.button(
                actions,
                t!(c"stopwatch.controls.reset"),
                GHOST,
                Action::StopwatchReset,
            )?;
            // Laps scroll inside their own card, newest first.
            let laps = card_create(tab)?;
            object_set_width(laps, percentage(100)?)?;
            object_set_flex_grow(laps, 1)?;
            object_set_min_max_size(laps, 0, 16_384, 48, 16_384, 0)?;
            object_set_padding(laps, 8)?;
            // Shown once the first lap is recorded.
            object_add_flag(laps, ObjectFlag::Hidden)?;
            let text = self.label(laps, "", FONT_MEDIUM)?;
            object_set_width(text, percentage(100)?)?;
            self.texts[Text::Laps as usize] = text;
            self.laps_card = laps;
            Ok(())
        }
    }

    unsafe fn build_timer_tab(&mut self) -> wasm::Result<()> {
        unsafe {
            let tab = self.tab(t!(c"tabs.timer"))?;
            // Idle: pick hours, minutes and seconds.
            let picker = self.row(tab)?;
            let (hours, minutes, seconds) = split_duration(300);
            self.timer_rollers[0] = self.roller(picker, &two_digit_options(24), hours, false)?;
            self.label(picker, ":", FONT_LARGE)?;
            self.timer_rollers[1] = self.roller(picker, &two_digit_options(60), minutes, false)?;
            self.label(picker, ":", FONT_LARGE)?;
            self.timer_rollers[2] = self.roller(picker, &two_digit_options(60), seconds, false)?;
            self.timer_picker = picker;

            // Running, paused or finished: a progress ring with the time left.
            let ring = Self::ring(tab, if self.compact { 120 } else { 240 }, 1000)?;
            object_add_flag(ring, ObjectFlag::Hidden)?;
            let remaining_font = if self.compact {
                FONT_LARGE
            } else {
                FONT_EXTRA_LARGE
            };
            let remaining = self.label(ring, "", remaining_font)?;
            object_align(remaining, Align::Center, 0, -8)?;
            self.texts[Text::TimerRemaining as usize] = remaining;
            let duration = self.label(ring, "", FONT_SMALL)?;
            object_align(
                duration,
                Align::Center,
                0,
                if self.compact { 16 } else { 24 },
            )?;
            self.texts[Text::TimerDuration as usize] = duration;
            self.timer_ring = ring;

            let idle = self.row(tab)?;
            self.button(
                idle,
                t!(c"timer.controls.start"),
                PRIMARY,
                Action::TimerStart,
            )?;
            self.timer_idle_actions = idle;
            let active = self.row(tab)?;
            self.button(
                active,
                t!(c"timer.controls.toggle_pause"),
                PRIMARY,
                Action::TimerToggle,
            )?;
            self.button(
                active,
                t!(c"timer.controls.restart"),
                OUTLINE,
                Action::TimerRestart,
            )?;
            self.button(
                active,
                t!(c"timer.controls.cancel"),
                DESTRUCTIVE,
                Action::TimerCancel,
            )?;
            object_add_flag(active, ObjectFlag::Hidden)?;
            self.timer_active_actions = active;
            Ok(())
        }
    }

    /// Read-only progress ring with values `0..=maximum`.
    unsafe fn ring(parent: ObjectHandle, size: i32, maximum: i32) -> wasm::Result<ObjectHandle> {
        unsafe {
            let ring = arc_create(parent)?;
            object_set_size(ring, size, size)?;
            range_set_range(ring, 0, maximum)?;
            range_set_value(ring, 0, false)?;
            object_remove_flag(ring, ObjectFlag::Clickable)?;
            // An indicator, not a control: no draggable knob.
            object_set_background(ring, 0, 0, PART_KNOB)?;
            object_set_border(ring, 0, 0, 0, PART_KNOB)?;
            object_set_padding(ring, 0)?;
            Ok(ring)
        }
    }

    /// A picker with one option per line. Times of day wrap like a watch; durations start at 0.
    /// The host retains 15 copies of a wrapping roller's options, so only
    /// the two alarm rollers wrap to stay within the per-app options budget.
    unsafe fn roller(
        &self,
        parent: ObjectHandle,
        options: &CStr,
        selected: u32,
        wrap: bool,
    ) -> wasm::Result<ObjectHandle> {
        unsafe {
            let roller = roller_create(parent)?;
            roller_set_options(
                roller,
                options.as_ptr(),
                if wrap {
                    RollerMode::Infinite
                } else {
                    RollerMode::Normal
                },
            )?;
            roller_set_visible_row_count(roller, if self.compact { 3 } else { 5 })?;
            roller_set_selected(roller, selected, AnimEnable::Off)?;
            Ok(roller)
        }
    }

    unsafe fn label(
        &self,
        parent: ObjectHandle,
        text: &str,
        font: u32,
    ) -> wasm::Result<ObjectHandle> {
        unsafe {
            let label = label_create(parent)?;
            object_set_font(label, font, 0)?;
            Self::text(label, text)?;
            Ok(label)
        }
    }

    /// Full-width, centered label.
    unsafe fn centered(&self, parent: ObjectHandle, font: u32) -> wasm::Result<ObjectHandle> {
        unsafe {
            let label = self.label(parent, "", font)?;
            object_set_width(label, percentage(100)?)?;
            object_set_text_align(label, TextAlign::Center as u32, 0)?;
            Ok(label)
        }
    }

    unsafe fn text(label: ObjectHandle, text: &str) -> wasm::Result<()> {
        let text = CString::new(text).map_err(|_| -1)?;
        unsafe { label_set_text(label, text.as_ptr()) }
    }

    /// Transparent, centered, wrapping row.
    unsafe fn row(&self, parent: ObjectHandle) -> wasm::Result<ObjectHandle> {
        unsafe {
            let row = object_create(parent)?;
            object_set_background(row, 0, 0, 0)?;
            object_set_border(row, 0, 0, 0, 0)?;
            object_set_padding(row, 6)?;
            object_set_width(row, percentage(100)?)?;
            object_set_height(row, size_content())?;
            object_set_flex_flow(row, FlexFlow::RowWrap)?;
            object_set_flex_align(row, FlexAlign::Center, FlexAlign::Center, FlexAlign::Center)?;
            object_remove_flag(row, ObjectFlag::Scrollable)?;
            Ok(row)
        }
    }

    /// Centered on wide screens; compact tabs overflow and must scroll from the
    /// top, which centering would clip.
    fn tab_alignment(&self) -> FlexAlign {
        if self.compact {
            FlexAlign::Start
        } else {
            FlexAlign::Center
        }
    }

    unsafe fn align_tab(tab: ObjectHandle, main: FlexAlign) -> wasm::Result<()> {
        unsafe { object_set_flex_align(tab, main, FlexAlign::Center, FlexAlign::Center) }
    }

    unsafe fn tab(&self, name: &CStr) -> wasm::Result<ObjectHandle> {
        unsafe {
            let tab = tabview_add_tab(self.tabs, name.as_ptr())?;
            object_set_flex_flow(tab, FlexFlow::Column)?;
            Self::align_tab(tab, self.tab_alignment())?;
            object_set_font(tab, FONT_MEDIUM, 0)?;
            object_set_padding(tab, 6)?;
            Ok(tab)
        }
    }

    unsafe fn button(
        &mut self,
        parent: ObjectHandle,
        text: &CStr,
        variant: u32,
        action: Action,
    ) -> wasm::Result<ObjectHandle> {
        unsafe {
            let button = button_create(parent)?;
            object_set_theme_variant(button, variant)?;
            let label = label_create(button)?;
            label_set_text(label, text.as_ptr())?;
            object_align(label, Align::Center, 0, 0)?;
            self.controls.push((button, action));
            Ok(button)
        }
    }

    unsafe fn set_hidden(object: ObjectHandle, hidden: bool) -> wasm::Result<()> {
        unsafe {
            if hidden {
                object_add_flag(object, ObjectFlag::Hidden)
            } else {
                object_remove_flag(object, ObjectFlag::Hidden)
            }
        }
    }

    /// Saves on the next loop turn, after the screen shows the change:
    /// a settings write can take far longer than a frame.
    fn persist(&mut self) {
        self.save_pending = true;
    }

    fn flush_save(&mut self) {
        if !core::mem::take(&mut self.save_pending) {
            return;
        }
        if let Some(store) = &mut self.store {
            self.persistence_error = match store.save(&self.settings) {
                Ok(()) => false,
                Err(error) => {
                    eprintln!("Clock settings could not be saved: {error}");
                    true
                }
            };
        }
    }

    fn tick(&mut self, now: u64, wall: Option<u64>) -> bool {
        let mut changed = self.timer.tick(now);
        if let (Some(alarm), Some(wall)) = (self.settings.alarm.as_mut(), wall)
            && alarm.tick(wall, &self.zone)
        {
            self.alarm_alert.ring();
            self.persist();
            changed = true;
        }
        self.alarm_alert.tick(now) || changed
    }

    unsafe fn act(&mut self, action: Action, now: u64, wall: Option<u64>) -> wasm::Result<()> {
        unsafe {
            match action {
                Action::AlarmDay(index) => {
                    self.selected_days[index] = !self.selected_days[index];
                    let variant = if self.selected_days[index] {
                        PRIMARY
                    } else {
                        OUTLINE
                    };
                    object_set_theme_variant(self.days[index], variant)?;
                }
                Action::AlarmSave => {
                    if let Some(wall) = wall {
                        let days = self
                            .selected_days
                            .iter()
                            .enumerate()
                            .filter(|(_, selected)| **selected)
                            .fold(0u8, |days, (index, _)| days | 1 << index);
                        let hour = roller_get_selected(self.alarm_hour)?.min(23) as u8;
                        let minute = roller_get_selected(self.alarm_minute)?.min(59) as u8;
                        let mut alarm = Alarm::new(hour, minute, days).unwrap();
                        alarm.arm(wall, &self.zone);
                        self.settings.alarm = Some(alarm);
                        self.alarm_alert.dismiss();
                        self.persist();
                    }
                }
                Action::AlarmDisable | Action::AlarmDelete => {
                    if let Some(alarm) = self.settings.alarm.as_mut() {
                        alarm.disable();
                    }
                    if matches!(action, Action::AlarmDelete) {
                        self.settings.alarm = None;
                    }
                    self.alarm_alert.dismiss();
                    self.persist();
                }
                Action::StopwatchToggle => {
                    if self.watch.is_running() {
                        self.watch.pause(now);
                    } else {
                        self.watch.start(now);
                    }
                }
                Action::Lap => {
                    self.watch.lap(now);
                }
                Action::StopwatchReset => self.watch.reset(),
                Action::TimerStart => {
                    let seconds = join_duration(
                        roller_get_selected(self.timer_rollers[0])?,
                        roller_get_selected(self.timer_rollers[1])?,
                        roller_get_selected(self.timer_rollers[2])?,
                    );
                    self.timer.start(u64::from(seconds) * 1000, now);
                }
                Action::TimerToggle => {
                    if self.timer.is_running() {
                        self.timer.pause(now);
                    } else {
                        self.timer.resume(now);
                    }
                }
                Action::TimerRestart => self.timer.restart(now),
                Action::TimerCancel => self.timer.cancel(),
                Action::Snooze => {
                    self.alarm_alert.snooze(now);
                }
                Action::PickDate => self.open_picker(self.today(wall))?,
                Action::PickToday => {
                    if let (Some(picker), Some(today)) = (&self.picker, self.today(wall)) {
                        for (roller, selected) in picker.rollers.iter().zip(today.rollers()) {
                            roller_set_selected(*roller, selected, AnimEnable::Off)?;
                        }
                    }
                }
                Action::ClosePicker => self.close_picker()?,
                Action::Dismiss => {
                    self.alarm_alert.dismiss();
                    self.timer.acknowledge();
                }
            }
            Ok(())
        }
    }

    fn set_text(&mut self, slot: Text, text: String) -> wasm::Result<()> {
        let index = slot as usize;
        if self.rendered[index] != text {
            unsafe { Self::text(self.texts[index], &text)? };
            self.rendered[index] = text;
        }
        Ok(())
    }

    unsafe fn render(&mut self, now: u64, wall: Option<u64>) -> wasm::Result<()> {
        let mut alert = Vec::new();
        if self.alarm_alert.is_ringing() {
            alert.push(t!("alerts.alarm_ringing").trim());
        }
        if self.timer.finished() {
            alert.push(t!("alerts.timer_finished").trim());
        }
        if self.alarm_alert.is_snoozed() {
            alert.push(t!("alerts.alarm_snoozed").trim());
        }
        if self.persistence_error {
            alert.push(t!("errors.settings_save_failed").trim());
        }
        let republican_day = if self.settings.republican_date {
            self.local_seconds(wall)
                .map(|seconds| seconds.div_euclid(86_400))
        } else {
            None
        };
        if republican_day != self.republican_day {
            self.republican_day = republican_day;
            let republican = republican_day
                .and_then(|day| Day::from_local_seconds(day * 86_400))
                .and_then(|day| day.republican(FRENCH_LETTERS));
            self.set_text(Text::RepublicanDate, republican.unwrap_or_default())?;
        }
        let shown = Shown {
            banner: Some(!alert.is_empty()),
            snooze: Some(self.alarm_alert.is_ringing()),
            timer_active: Some(self.timer.is_active()),
            laps: Some(!self.watch.laps().is_empty()),
            republican_date: Some(
                !self.rendered[Text::RepublicanDate as usize].is_empty() && self.picker.is_none(),
            ),
        };
        self.set_text(Text::Alert, alert.join("\n"))?;
        unsafe {
            if shown.banner != self.shown.banner {
                Self::set_hidden(self.banner, alert.is_empty())?;
            }
            if shown.snooze != self.shown.snooze {
                Self::set_hidden(self.snooze, !self.alarm_alert.is_ringing())?;
            }
            if shown.laps != self.shown.laps {
                Self::set_hidden(self.laps_card, self.watch.laps().is_empty())?;
            }
            if shown.timer_active != self.shown.timer_active {
                let running = self.timer.is_active();
                Self::set_hidden(self.timer_picker, running)?;
                Self::set_hidden(self.timer_idle_actions, running)?;
                Self::set_hidden(self.timer_ring, !running)?;
                Self::set_hidden(self.timer_active_actions, !running)?;
            }
            if shown.republican_date != self.shown.republican_date {
                let label = self.texts[Text::RepublicanDate as usize];
                Self::set_hidden(label, shown.republican_date != Some(true))?;
            }
        }
        self.shown = shown;

        // Every view is refreshed; unchanged text costs no host call.
        {
            let (time, date) = wall.and_then(|wall| i64::try_from(wall).ok()).map_or_else(
                || {
                    (
                        t!("clock.errors.host_unavailable").to_string(),
                        String::new(),
                    )
                },
                |wall| {
                    let formatter = local_formatter(&self.zone, wall);
                    let pattern = if self.settings.twelve_hour {
                        "%I:%M:%S %p"
                    } else {
                        "%H:%M:%S"
                    };
                    let (mut time, mut date) = (String::new(), String::new());
                    let _ = formatter.write(&mut time, wall, pattern);
                    let _ = formatter.write(&mut date, wall, "%a %d %b %Y");
                    date.push(' ');
                    date.push_str(self.zone.from_utc(wall).abbreviation);
                    (time, date)
                },
            );
            self.set_text(Text::Time, time)?;
            self.set_text(Text::Date, date)?;
            unsafe { self.render_picker()? };
            if let (false, Some(wall)) = (self.clock_ring == 0, wall) {
                unsafe { range_set_value(self.clock_ring, (wall % 60) as i32, false)? };
            }
        }
        {
            let mut status = String::new();
            match self.settings.alarm {
                Some(saved) if saved.enabled() => {
                    status.push_str(t!("alarm.status.enabled"));
                    status.push_str(&format!("{:02}:{:02}", saved.hour, saved.minute));
                    if let Some(next) = saved.next().and_then(|value| i64::try_from(value).ok()) {
                        status.push('\n');
                        let _ = local_formatter(&self.zone, next).write(
                            &mut status,
                            next,
                            "%a %d %b %H:%M",
                        );
                        status.push(' ');
                        status.push_str(self.zone.from_utc(next).abbreviation);
                    }
                }
                Some(_) => status.push_str(t!("alarm.status.disabled")),
                None => status.push_str(t!("alarm.status.no_saved_alarm")),
            }
            self.set_text(Text::AlarmStatus, status)?;
        }
        {
            use core::fmt::Write;
            self.set_text(
                Text::Stopwatch,
                format_duration(self.watch.elapsed(now), true),
            )?;
            let mut laps = String::new();
            let count = self.watch.laps().len();
            if count != 0 {
                // Compiled locale forms; selection does not allocate.
                let _ = write!(
                    &mut laps,
                    "{}",
                    embedded_i18n::t!("stopwatch.laps.recorded", count = count)
                );
            }
            for (index, lap) in self.watch.laps().iter().enumerate().rev() {
                let _ = write!(laps, "\n{}: {}", index + 1, format_duration(*lap, true));
            }
            self.set_text(Text::Laps, laps)?;
        }
        if self.timer.is_active() {
            let remaining = self.timer.remaining(now);
            unsafe {
                range_set_value(
                    self.timer_ring,
                    remaining_permille(remaining, self.timer.duration()),
                    false,
                )?;
            }
            self.set_text(
                Text::TimerRemaining,
                format_duration(remaining.div_ceil(1000) * 1000, false),
            )?;
            self.set_text(
                Text::TimerDuration,
                format!(
                    "{}: {}",
                    t!("timer.labels.duration"),
                    format_duration(self.timer.duration(), false)
                ),
            )?;
        }
        Ok(())
    }
}

fn format_duration(milliseconds: u64, tenths: bool) -> String {
    let seconds = milliseconds / 1000;
    let mut text = format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    );
    if tenths {
        text.push_str(&format!(".{}", milliseconds % 1000 / 100));
    }
    text
}
