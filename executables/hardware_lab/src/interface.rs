//! The GPIO Lab window. It shows one line at a time and changes a line only
//! after a deliberate action: Apply, Toggle or Blink. Selecting a line only
//! reads its capabilities.

use crate::line;
use embedded_i18n::t;
use hardware_lab::{Blink, Capabilities, Choices, Drive, Failure, Mode, Pull};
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
    /// The last accepted configuration, shown again when the line is selected.
    mode: Mode,
    pull: Pull,
    drive: Drive,
}

impl Held {
    fn is_output(&self) -> bool {
        self.mode.is_output()
    }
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
    blink_button: ObjectHandle,
    blink_label: ObjectHandle,
    status: ObjectHandle,
    names: Vec<String>,
    selected: Option<String>,
    modes: Choices<Mode>,
    pulls: Choices<Pull>,
    drives: Choices<Drive>,
    held: Vec<Held>,
    blink: Option<(String, Blink)>,
    confirm_output: bool,
    shown_level: Option<&'static CStr>,
    shown_output: Option<bool>,
    /// The failure that the status label shows, if any.
    shown_failure: Option<Failure>,
    shown_blink: Option<&'static CStr>,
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
            && !unsafe { lab.handle_event(event, epoch.elapsed().as_millis() as u64)? }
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
            let (blink_button, blink_label) = button(output_controls, t!(c"actions.blink"))?;
            let status = label(window, t!(c"status.ready"))?;
            object_set_font(status, 0, 0)?;
            object_set_font(capabilities, 0, 0)?;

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
                blink_button,
                blink_label,
                status,
                names: Vec::new(),
                selected: None,
                modes: Capabilities::default().modes(),
                pulls: Capabilities::default().pulls(),
                drives: Capabilities::default().drives(),
                held: Vec::new(),
                blink: None,
                confirm_output: false,
                shown_level: None,
                shown_output: None,
                shown_failure: None,
                shown_blink: None,
                next_read: 0,
            };
            lab.refresh_lines()?;
            Ok(lab)
        }
    }

    fn timeout(&self, now: u64) -> u32 {
        let read = if self.held_output(self.selected.as_deref()) == Some(false) {
            self.next_read.saturating_sub(now)
        } else {
            u64::MAX
        };
        let blink = self
            .blink
            .as_ref()
            .map_or(u64::MAX, |(_, blink)| blink.remaining(now));
        match read.min(blink) {
            u64::MAX => WAIT_WITHOUT_TIME_LIMIT,
            // Never wait for nothing: a zero timeout only checks the queue.
            remaining => remaining.clamp(1, u64::from(u32::MAX - 1)) as u32,
        }
    }

    unsafe fn handle_event(&mut self, event: EventRecord, now: u64) -> wasm::Result<bool> {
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
                    self.blink = None;
                    self.toggle()?;
                } else if target == self.blink_button {
                    self.switch_blink(now)?;
                }
            }
            Ok(true)
        }
    }

    unsafe fn tick(&mut self, now: u64) -> wasm::Result<()> {
        unsafe {
            if self
                .blink
                .as_mut()
                .is_some_and(|(_, blink)| blink.is_due(now))
            {
                if let Some((name, _)) = &self.blink
                    && let Err(failure) = self.invert(name)
                {
                    self.blink = None;
                    self.show_failure(failure)?;
                }
                self.show_level()?;
            }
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
                self.blink = None;
                label_set_text(self.capabilities, c"".as_ptr())?;
                self.selected = None;
                return self.set_status(t!(c"status.no_lines"));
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
        // The blink has no control on another line: stop it. Refresh selects
        // the same line again and keeps its blink.
        self.blink.take_if(|(blinking, _)| *blinking != name);
        let held = self.held.iter().find(|held| held.name == name);
        let configuration = held.map(|held| (held.mode, held.pull, held.drive));
        let reported = match held {
            Some(held) => line::capabilities(&held.file),
            None => line::open_readable(&name).and_then(|file| line::capabilities(&file)),
        };
        self.selected = Some(name);
        unsafe {
            match reported {
                Ok(capabilities) => {
                    self.show_capabilities(capabilities, configuration)?;
                    set_hidden(self.controls, false)?;
                    self.set_status(t!(c"status.ready"))?;
                }
                Err(error) => {
                    label_set_text(self.capabilities, c"".as_ptr())?;
                    // A held line keeps its Release and Toggle controls.
                    set_hidden(self.controls, configuration.is_none())?;
                    self.show_failure(line::failure(&error))?;
                    // The line state is unknown: show no level next to the failure.
                    return self.show_level_text(c"");
                }
            }
            self.show_level()
        }
    }

    /// Shows the choices of a line. For a held line, `configuration` selects
    /// the entries that the last Apply used.
    unsafe fn show_capabilities(
        &mut self,
        capabilities: Capabilities,
        configuration: Option<(Mode, Pull, Drive)>,
    ) -> wasm::Result<()> {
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
            if let Some((mode, pull, drive)) = configuration {
                select_choice(self.mode, self.modes.position(mode))?;
                select_choice(self.pull, self.pulls.position(pull))?;
                select_choice(self.drive, self.drives.position(drive))?;
            }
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
                return self.set_status(t!(c"status.confirm_output"));
            }
            self.confirm_output = false;
            self.blink.take_if(|(blinking, _)| *blinking == name);
            let position = self.held.iter().position(|held| held.name == name);
            let result = match position {
                Some(index) => {
                    let result = line::configure(&self.held[index].file, mode, pull, drive);
                    match result {
                        Ok(()) => {
                            let held = &mut self.held[index];
                            (held.mode, held.pull, held.drive) = (mode, pull, drive);
                        }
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
                        mode,
                        pull,
                        drive,
                    });
                    Ok(())
                }),
            };
            match result {
                Ok(()) => self.set_status(t!(c"status.configured"))?,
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
        self.blink
            .take_if(|(blinking, _)| *blinking == self.held[index].name);
        unsafe {
            match line::release(&self.held[index].file) {
                Ok(()) => {
                    // Closing the descriptor gives the line to other programs.
                    self.held.swap_remove(index);
                    self.set_status(t!(c"status.ready"))?;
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
                self.blink = None;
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
            .find(|held| held.name == name && held.is_output())
            .ok_or(Failure::Unconfigured)?;
        line::level(&held.file)
            .and_then(|high| line::set_level(&held.file, !high))
            .map_err(|error| line::failure(&error))
    }

    unsafe fn switch_blink(&mut self, now: u64) -> wasm::Result<()> {
        let Some(name) = self.selected.clone() else {
            return Ok(());
        };
        if self
            .blink
            .take_if(|(blinking, _)| *blinking == name)
            .is_none()
            && self.held_output(Some(&name)) == Some(true)
        {
            self.blink = Some((name, Blink::start(now)));
        }
        unsafe { self.show_level() }
    }

    /// `Some(true)` for a held output, `Some(false)` for a held input.
    fn held_output(&self, name: Option<&str>) -> Option<bool> {
        let name = name?;
        self.held
            .iter()
            .find(|held| held.name == name)
            .map(Held::is_output)
    }

    /// Shows the level of the selected line and the controls of an output.
    /// It changes an object only when its state changes, so the input poll
    /// does not redraw the window.
    unsafe fn show_level(&mut self) -> wasm::Result<()> {
        let selected = self.selected.as_deref();
        let held = selected.and_then(|name| self.held.iter().find(|held| held.name == name));
        let output = held.is_some_and(Held::is_output);
        let mut failure = None;
        let text = match held.map(|held| (held.is_output(), line::level(&held.file))) {
            None => t!(c"level.free"),
            Some((false, Ok(false))) => t!(c"level.input_low"),
            Some((false, Ok(true))) => t!(c"level.input_high"),
            Some((true, Ok(false))) => t!(c"level.output_low"),
            Some((true, Ok(true))) => t!(c"level.output_high"),
            Some((_, Err(error))) => {
                failure = Some(line::failure(&error));
                c""
            }
        };
        let blinking = output
            && self
                .blink
                .as_ref()
                .is_some_and(|(blinking, _)| Some(blinking.as_str()) == selected);
        let blink_text = if blinking {
            t!(c"actions.stop")
        } else {
            t!(c"actions.blink")
        };
        unsafe {
            // A failing poll repeats every refresh: write the status once.
            if let Some(failure) = failure
                && self.shown_failure != Some(failure)
            {
                self.show_failure(failure)?;
            }
            self.show_level_text(text)?;
            if self.shown_output != Some(output) {
                set_hidden(self.output_controls, !output)?;
                self.shown_output = Some(output);
            }
            if self.shown_blink != Some(blink_text) {
                label_set_text(self.blink_label, blink_text.as_ptr())?;
                self.shown_blink = Some(blink_text);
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

    unsafe fn set_status(&mut self, text: &'static CStr) -> wasm::Result<()> {
        self.shown_failure = None;
        unsafe { label_set_text(self.status, text.as_ptr()) }
    }

    unsafe fn show_failure(&mut self, failure: Failure) -> wasm::Result<()> {
        let text = match failure {
            Failure::Busy => t!(c"status.busy"),
            Failure::Permission => t!(c"status.permission"),
            Failure::Refused => t!(c"status.refused"),
            Failure::Missing => t!(c"status.missing"),
            Failure::Unconfigured | Failure::Other => t!(c"status.failed"),
        };
        unsafe { self.set_status(text)? };
        self.shown_failure = Some(failure);
        Ok(())
    }

    unsafe fn close(&mut self) -> wasm::Result<()> {
        self.release_all();
        unsafe { object_delete(self.window) }
    }

    /// Stops the blink and releases every line that the application
    /// configured. Nothing can show an error any more, so a failed release
    /// does not stop the others.
    fn release_all(&mut self) {
        self.blink = None;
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

/// Selects the entry at `index`, or the first one when the list lacks it.
unsafe fn select_choice(list: ObjectHandle, index: Option<usize>) -> wasm::Result<()> {
    unsafe { dropdown_set_selected(list, index.unwrap_or(0) as u32) }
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
        // The guest padding call also sets both gaps: without it, the
        // buttons and lists of a row touch each other.
        object_set_padding(object, layout::GAP)?;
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
