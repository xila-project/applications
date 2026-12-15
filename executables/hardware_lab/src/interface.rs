//! The GPIO Lab window. It shows one line at a time and changes a line only
//! after a deliberate action: Apply or Toggle. Selecting a line only
//! reads its capabilities.

use crate::line;
use embedded_i18n::t;
use hardware_lab::{Capabilities, Choices, Drive, Failure, Mode, Pull};
use std::{
    ffi::{CStr, CString},
    fs::File,
    time::Instant,
};
use wasm::*;

include!(concat!(env!("OUT_DIR"), "/shortcut_icon.rs"));

/// Time between two reads of the selected input line.
const INPUT_REFRESH: u64 = 250;

/// A line that this application configured. It keeps the descriptor open, so
/// no other program can take the line until the application releases it.
struct Held {
    name: String,
    file: File,
    output: bool,
}

struct Lab {
    window: ObjectHandle,
    lines: ObjectHandle,
    refresh: ObjectHandle,
    capabilities: ObjectHandle,
    controls: ObjectHandle,
    mode: ObjectHandle,
    pull: ObjectHandle,
    drive: ObjectHandle,
    apply: ObjectHandle,
    release: ObjectHandle,
    level: ObjectHandle,
    output_controls: ObjectHandle,
    toggle: ObjectHandle,
    status: ObjectHandle,
    names: Vec<String>,
    selected: Option<String>,
    modes: Choices<Mode>,
    pulls: Choices<Pull>,
    drives: Choices<Drive>,
    held: Vec<Held>,
    confirm_output: bool,
    shown_level: Option<&'static CStr>,
    shown_output: Option<bool>,
    next_read: u64,
}

pub fn run() -> wasm::Result<()> {
    require_graphics(GUEST_MINIMUM_MINOR, FEATURE_GRAPHICS)?;
    let mut lab = unsafe { Lab::new()? };
    // A line keeps its configuration after its descriptor closes, and
    // `process::exit` skips destructors: release the lines on every exit path.
    let result = event_loop(&mut lab);
    lab.release_all();
    result
}

fn event_loop(lab: &mut Lab) -> wasm::Result<()> {
    let epoch = Instant::now();
    loop {
        let now = epoch.elapsed().as_millis() as u64;
        unsafe { lab.tick(now)? };
        if let Some(event) = wait_for_window_event(lab.window, lab.timeout(now))?
            && !unsafe { lab.handle_event(event)? }
        {
            return Ok(());
        }
    }
}

impl Lab {
    unsafe fn new() -> wasm::Result<Self> {
        unsafe {
            let window = window_create()?;
            window_set_icon(window, ICON_TEXT.as_ptr(), ICON_COLOR)?;
            window_set_caption(window, APPLICATION_NAME.as_ptr(), 0)?;
            object_set_padding(window, 4)?;
            object_set_flex_flow(window, FlexFlow::Column)?;

            let top = container(window, FlexFlow::Row)?;
            let lines = dropdown_create(top)?;
            object_set_width(lines, 0)?;
            object_set_flex_grow(lines, 1)?;
            let (refresh, _) = button(top, t!(c"actions.refresh"))?;
            let capabilities = label(window, c"")?;

            let controls = container(window, FlexFlow::Column)?;
            let choices = container(controls, FlexFlow::Row)?;
            let mode = dropdown_create(choices)?;
            let pull = dropdown_create(choices)?;
            let drive = dropdown_create(choices)?;
            for list in [mode, pull, drive] {
                object_set_width(list, 0)?;
                object_set_flex_grow(list, 1)?;
            }
            let actions = container(controls, FlexFlow::Row)?;
            let (apply, _) = button(actions, t!(c"actions.apply"))?;
            let (release, _) = button(actions, t!(c"actions.release"))?;
            let level = label(controls, c"")?;
            let output_controls = container(controls, FlexFlow::Row)?;
            let (toggle, _) = button(output_controls, t!(c"actions.toggle"))?;
            let status = label(window, t!(c"status.ready"))?;

            let mut lab = Self {
                window,
                lines,
                refresh,
                capabilities,
                controls,
                mode,
                pull,
                drive,
                apply,
                release,
                level,
                output_controls,
                toggle,
                status,
                names: Vec::new(),
                selected: None,
                modes: Capabilities::default().modes(),
                pulls: Capabilities::default().pulls(),
                drives: Capabilities::default().drives(),
                held: Vec::new(),
                confirm_output: false,
                shown_level: None,
                shown_output: None,
                next_read: 0,
            };
            lab.refresh_lines()?;
            Ok(lab)
        }
    }

    fn timeout(&self, now: u64) -> u32 {
        if self.held_output(self.selected.as_deref()) == Some(false) {
            // Never wait for nothing: a zero timeout only checks the queue.
            self.next_read.saturating_sub(now).clamp(1, INPUT_REFRESH) as u32
        } else {
            WAIT_WITHOUT_TIME_LIMIT
        }
    }

    unsafe fn handle_event(&mut self, event: EventRecord) -> wasm::Result<bool> {
        let code = event.kind;
        let target = event.target;
        unsafe {
            if code == EVENT_CLOSE_REQUESTED {
                self.close()?;
                return Ok(false);
            }
            if code == EventCode::ValueChanged as u32 {
                // A changed choice needs a new confirmation.
                self.confirm_output = false;
                if target == self.lines {
                    let index = dropdown_get_selected(self.lines)? as usize;
                    self.select(index)?;
                } else if target == self.mode {
                    self.show_drive()?;
                }
            } else if code == EventCode::Clicked as u32 {
                // Only two Apply selections in a row confirm an output.
                if target != self.apply {
                    self.confirm_output = false;
                }
                if target == self.refresh {
                    self.refresh_lines()?;
                } else if target == self.apply {
                    self.apply()?;
                } else if target == self.release {
                    self.release()?;
                } else if target == self.toggle {
                    self.toggle()?;
                }
            }
            Ok(true)
        }
    }

    unsafe fn tick(&mut self, now: u64) -> wasm::Result<()> {
        unsafe {
            if self.held_output(self.selected.as_deref()) == Some(false) && now >= self.next_read {
                self.next_read = now + INPUT_REFRESH;
                self.show_level()?;
            }
            Ok(())
        }
    }

    unsafe fn refresh_lines(&mut self) -> wasm::Result<()> {
        self.names = line::names();
        unsafe {
            let Some(first) = self.names.first().cloned() else {
                dropdown_set_options(self.lines, c"-".as_ptr())?;
                set_hidden(self.controls, true)?;
                label_set_text(self.capabilities, c"".as_ptr())?;
                self.selected = None;
                return label_set_text(self.status, t!(c"status.no_lines").as_ptr());
            };
            let options = CString::new(self.names.join("\n")).map_err(|_| -1)?;
            dropdown_set_options(self.lines, options.as_ptr())?;
            let keep = self.selected.take().unwrap_or(first);
            let index = self
                .names
                .iter()
                .position(|name| *name == keep)
                .unwrap_or(0);
            dropdown_set_selected(self.lines, index as u32)?;
            self.select(index)
        }
    }

    /// Shows a line. It reads the capabilities and does not change the line.
    unsafe fn select(&mut self, index: usize) -> wasm::Result<()> {
        let Some(name) = self.names.get(index).cloned() else {
            return Ok(());
        };
        self.confirm_output = false;
        let reported = match self.held.iter().find(|held| held.name == name) {
            Some(held) => line::capabilities(&held.file),
            None => line::open_readable(&name).and_then(|file| line::capabilities(&file)),
        };
        self.selected = Some(name);
        unsafe {
            match reported {
                Ok(capabilities) => {
                    self.show_capabilities(capabilities)?;
                    set_hidden(self.controls, false)?;
                    label_set_text(self.status, t!(c"status.ready").as_ptr())?;
                }
                Err(error) => {
                    label_set_text(self.capabilities, c"".as_ptr())?;
                    set_hidden(self.controls, true)?;
                    self.show_failure(line::failure(&error))?;
                    // The line state is unknown: show no level next to the failure.
                    return self.show_level_text(c"");
                }
            }
            self.show_level()
        }
    }

    unsafe fn show_capabilities(&mut self, capabilities: Capabilities) -> wasm::Result<()> {
        self.modes = capabilities.modes();
        self.pulls = capabilities.pulls();
        self.drives = capabilities.drives();
        let mut summary = text(t!(c"capabilities.title")).to_owned();
        for (supported, word) in [
            (capabilities.input, t!(c"mode.input")),
            (capabilities.output, t!(c"capabilities.output")),
            (capabilities.pull_up, t!(c"pull.up")),
            (capabilities.pull_down, t!(c"pull.down")),
            (capabilities.open_drain, t!(c"drive.open_drain")),
        ] {
            if supported {
                summary.push_str(" | ");
                summary.push_str(text(word));
            }
        }
        unsafe {
            let summary = CString::new(summary).map_err(|_| -1)?;
            label_set_text(self.capabilities, summary.as_ptr())?;
            set_options(self.mode, self.modes.iter().map(mode_text))?;
            set_options(self.pull, self.pulls.iter().map(pull_text))?;
            set_options(self.drive, self.drives.iter().map(drive_text))?;
            set_hidden(self.mode, self.modes.is_empty())?;
            self.show_drive()
        }
    }

    /// Shows the drive list only for an output mode.
    unsafe fn show_drive(&self) -> wasm::Result<()> {
        unsafe {
            let index = dropdown_get_selected(self.mode)? as usize;
            let output = self.modes.get(index).is_some_and(Mode::is_output);
            set_hidden(self.drive, !output)
        }
    }

    unsafe fn apply(&mut self) -> wasm::Result<()> {
        let Some(name) = self.selected.clone() else {
            return Ok(());
        };
        unsafe {
            let selected = |list| dropdown_get_selected(list).map(|index| index as usize);
            let Some(mode) = self.modes.get(selected(self.mode)?) else {
                return Ok(());
            };
            let pull = self.pulls.get(selected(self.pull)?).unwrap_or(Pull::None);
            let drive = self
                .drives
                .get(selected(self.drive)?)
                .unwrap_or(Drive::PushPull);
            // Driving a pin can damage what is wired to it: ask twice.
            if mode.is_output() && !self.confirm_output {
                self.confirm_output = true;
                return label_set_text(self.status, t!(c"status.confirm_output").as_ptr());
            }
            self.confirm_output = false;
            let position = self.held.iter().position(|held| held.name == name);
            let result = match position {
                Some(index) => {
                    let result = line::configure(&self.held[index].file, mode, pull, drive);
                    match result {
                        Ok(()) => self.held[index].output = mode.is_output(),
                        // CONFIGURE releases the line before it requests it
                        // again, so a refused request leaves the line free.
                        Err(_) => drop(self.held.swap_remove(index)),
                    }
                    result
                }
                None => line::open(&name).and_then(|file| {
                    line::configure(&file, mode, pull, drive)?;
                    self.held.push(Held {
                        name,
                        file,
                        output: mode.is_output(),
                    });
                    Ok(())
                }),
            };
            match result {
                Ok(()) => label_set_text(self.status, t!(c"status.configured").as_ptr())?,
                Err(error) => self.show_failure(line::failure(&error))?,
            }
            self.show_level()
        }
    }

    unsafe fn release(&mut self) -> wasm::Result<()> {
        let Some(index) = self
            .held
            .iter()
            .position(|held| Some(&held.name) == self.selected.as_ref())
        else {
            return Ok(());
        };
        unsafe {
            match line::release(&self.held[index].file) {
                Ok(()) => {
                    // Closing the descriptor gives the line to other programs.
                    self.held.swap_remove(index);
                    label_set_text(self.status, t!(c"status.ready").as_ptr())?;
                }
                // Keep the descriptor, so that the user can try again.
                Err(error) => self.show_failure(line::failure(&error))?,
            }
            self.show_level()
        }
    }

    unsafe fn toggle(&mut self) -> wasm::Result<()> {
        let Some(name) = self.selected.clone() else {
            return Ok(());
        };
        unsafe {
            if let Err(failure) = self.invert(&name) {
                self.show_failure(failure)?;
            }
            self.show_level()
        }
    }

    /// Inverts the level of a held output line.
    fn invert(&self, name: &str) -> std::result::Result<(), Failure> {
        let held = self
            .held
            .iter()
            .find(|held| held.name == name && held.output)
            .ok_or(Failure::Unconfigured)?;
        line::level(&held.file)
            .and_then(|high| line::set_level(&held.file, !high))
            .map_err(|error| line::failure(&error))
    }

    /// `Some(true)` for a held output, `Some(false)` for a held input.
    fn held_output(&self, name: Option<&str>) -> Option<bool> {
        let name = name?;
        self.held
            .iter()
            .find(|held| held.name == name)
            .map(|held| held.output)
    }

    /// Shows the level of the selected line and the controls of an output.
    /// It changes an object only when its state changes, so the input poll
    /// does not redraw the window.
    unsafe fn show_level(&mut self) -> wasm::Result<()> {
        let selected = self.selected.as_deref();
        let held = selected.and_then(|name| self.held.iter().find(|held| held.name == name));
        let text = match held.map(|held| (held.output, line::level(&held.file))) {
            None => t!(c"level.free"),
            Some((false, Ok(false))) => t!(c"level.input_low"),
            Some((false, Ok(true))) => t!(c"level.input_high"),
            Some((true, Ok(false))) => t!(c"level.output_low"),
            Some((true, Ok(true))) => t!(c"level.output_high"),
            Some((_, Err(error))) => {
                unsafe { self.show_failure(line::failure(&error))? };
                c""
            }
        };
        let output = held.is_some_and(|held| held.output);
        unsafe {
            self.show_level_text(text)?;
            if self.shown_output != Some(output) {
                set_hidden(self.output_controls, !output)?;
                self.shown_output = Some(output);
            }
            Ok(())
        }
    }

    unsafe fn show_level_text(&mut self, text: &'static CStr) -> wasm::Result<()> {
        if self.shown_level != Some(text) {
            unsafe { label_set_text(self.level, text.as_ptr())? };
            self.shown_level = Some(text);
        }
        Ok(())
    }

    unsafe fn show_failure(&self, failure: Failure) -> wasm::Result<()> {
        let text = match failure {
            Failure::Busy => t!(c"status.busy"),
            Failure::Permission => t!(c"status.permission"),
            Failure::Refused => t!(c"status.refused"),
            Failure::Missing => t!(c"status.missing"),
            Failure::Unconfigured | Failure::Other => t!(c"status.failed"),
        };
        unsafe { label_set_text(self.status, text.as_ptr()) }
    }

    unsafe fn close(&mut self) -> wasm::Result<()> {
        self.release_all();
        unsafe { object_delete(self.window) }
    }

    /// Releases every line that the application configured. Nothing can show
    /// an error any more, so a failed release does not stop the others.
    fn release_all(&mut self) {
        for held in self.held.drain(..) {
            let _ = line::release(&held.file);
        }
    }
}

fn text(text: &'static CStr) -> &'static str {
    text.to_str().unwrap_or("")
}

fn mode_text(mode: Mode) -> &'static str {
    text(match mode {
        Mode::Input => t!(c"mode.input"),
        Mode::OutputLow => t!(c"mode.output_low"),
        Mode::OutputHigh => t!(c"mode.output_high"),
    })
}

fn pull_text(pull: Pull) -> &'static str {
    text(match pull {
        Pull::None => t!(c"pull.none"),
        Pull::Up => t!(c"pull.up"),
        Pull::Down => t!(c"pull.down"),
    })
}

fn drive_text(drive: Drive) -> &'static str {
    text(match drive {
        Drive::PushPull => t!(c"drive.push_pull"),
        Drive::OpenDrain => t!(c"drive.open_drain"),
    })
}

unsafe fn set_options<'a>(
    list: ObjectHandle,
    options: impl Iterator<Item = &'a str>,
) -> wasm::Result<()> {
    let options = CString::new(options.collect::<Vec<_>>().join("\n")).map_err(|_| -1)?;
    unsafe {
        dropdown_set_options(list, options.as_ptr())?;
        dropdown_set_selected(list, 0)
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

unsafe fn container(parent: ObjectHandle, flow: FlexFlow) -> wasm::Result<ObjectHandle> {
    unsafe {
        let object = object_create(parent)?;
        object_set_background(object, 0, 0, 0)?;
        object_set_border(object, 0, 0, 0, 0)?;
        object_set_padding(object, 0)?;
        object_remove_flag(object, ObjectFlag::Clickable)?;
        object_remove_flag(object, ObjectFlag::Scrollable)?;
        object_set_size(object, percentage(100)?, size_content())?;
        object_set_flex_flow(object, flow)?;
        object_set_flex_align(
            object,
            FlexAlign::Start,
            FlexAlign::Center,
            FlexAlign::Center,
        )?;
        Ok(object)
    }
}

unsafe fn label(parent: ObjectHandle, text: &CStr) -> wasm::Result<ObjectHandle> {
    unsafe {
        let label = label_create(parent)?;
        object_set_width(label, percentage(100)?)?;
        label_set_text(label, text.as_ptr())?;
        Ok(label)
    }
}

/// A button with a text label. Returns the button and its label.
unsafe fn button(parent: ObjectHandle, text: &CStr) -> wasm::Result<(ObjectHandle, ObjectHandle)> {
    unsafe {
        let button = button_create(parent)?;
        object_set_size(button, size_content(), size_content())?;
        let label = label_create(button)?;
        label_set_text(label, text.as_ptr())?;
        object_align(label, Align::Center, 0, 0)?;
        Ok((button, label))
    }
}
