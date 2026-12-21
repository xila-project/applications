use crate::{audio::Audio, storage};
use embedded_i18n::t;
use serpent::{
    game::{Direction, Game, MAXIMUM_LENGTH, Outcome, Step},
    input::{Command, SwipeTracker, command_from_key},
    layout::{self, BORDER, Layout},
    measurement::Measurement,
    tone,
};
use std::{
    ffi::{CStr, CString},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use wasm::*;

include!(concat!(env!("OUT_DIR"), "/shortcut_icon.rs"));

/// Value of `object_set_surface` for the muted surface.
const SURFACE_MUTED: u32 = 3;
/// Theme variants of buttons and badges.
const VARIANT_OUTLINE: u32 = 2;
const VARIANT_DESTRUCTIVE: u32 = 4;
/// Color of the field border, visible on the light and the dark theme.
const BORDER_COLOR: u32 = 0x71717a;
/// All four sides of a border (`LV_BORDER_SIDE_FULL`).
const BORDER_SIDE_FULL: u32 = 0x0f;
/// Number of events that one pass handles before it updates the game.
const EVENTS_PER_PASS: usize = 32;
/// The play area size is read again after this number of ticks, in case the
/// window did not report a resize.
const SIZE_CHECK_TICKS: u32 = 16;
/// Longest wait while a tone waits for the playback device, in milliseconds.
const AUDIO_POLL_MILLISECONDS: u32 = 10;

/// Phase of the interface. The game itself is in [`Game::state`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// A new game waits for the first direction.
    Ready,
    Running,
    Paused,
    Over,
}

struct Interface {
    window: ObjectHandle,
    play: ObjectHandle,
    field: ObjectHandle,
    food: ObjectHandle,
    score_label: ObjectHandle,
    status_label: ObjectHandle,
    pause_label: ObjectHandle,
    pause: ObjectHandle,
    restart: ObjectHandle,
    arrows: [(ObjectHandle, Direction); 4],
    layout: Layout,
    play_size: (i32, i32),
    /// Objects of the segments of the line, as a ring from tail to head.
    handles: [ObjectHandle; MAXIMUM_LENGTH],
    first: usize,
    count: usize,
    /// Hidden objects of earlier games, reused before a new object is created.
    spare: [ObjectHandle; MAXIMUM_LENGTH],
    spare_count: usize,
    game: Game,
    seed: u32,
    best: u32,
    /// Best score in the file, to write only an improvement.
    saved_best: u32,
    best_path: Option<String>,
    mode: Mode,
    swipe: SwipeTracker,
    next_tick: Instant,
    ticks_since_size_check: u32,
    audio: Option<Audio>,
    measurement: Option<Measurement>,
    /// Graphics calls of the tick in progress.
    calls: u32,
}

enum Flow {
    Continue,
    Exit,
}

pub fn run(measure: bool) -> wasm::Result<()> {
    let mut ui = unsafe { Interface::new(measure)? };
    loop {
        let mut queue_empty = false;
        for _ in 0..EVENTS_PER_PASS {
            let Some(event) = next_window_event(ui.window)? else {
                queue_empty = true;
                break;
            };
            if let Flow::Exit = ui.event(event)? {
                return ui.finish();
            }
        }
        let now = Instant::now();
        if ui.mode == Mode::Running && now >= ui.next_tick {
            ui.tick(now)?;
        }
        if let Some(audio) = ui.audio.as_mut() {
            audio.pump();
        }
        let timeout = if queue_empty { ui.timeout() } else { 0 };
        wait_window_event(ui.window, timeout)?;
    }
}

impl Interface {
    unsafe fn new(measure: bool) -> wasm::Result<Self> {
        unsafe {
            require_graphics(GUEST_MINIMUM_MINOR, FEATURE_GRAPHICS)?;
            let window = window_create()?;
            window_set_icon(window, ICON_TEXT.as_ptr(), ICON_COLOR)?;
            let _ = window_set_caption(window, APPLICATION_NAME.as_ptr(), 0);
            object_update_layout(window)?;
            let compact = object_get_width(window)? < 560 || object_get_height(window)? < 360;
            object_set_flex_flow(window, FlexFlow::Column)?;
            object_set_padding(window, if compact { 4 } else { 12 })?;
            object_remove_flag(window, ObjectFlag::Scrollable)?;
            object_set_font(window, 1, 0)?;

            let header = Self::container(window, FlexFlow::Row, 4)?;
            object_set_height(header, 40)?;
            object_set_flex_align(
                header,
                FlexAlign::Start,
                FlexAlign::Center,
                FlexAlign::Center,
            )?;
            let score_label = Self::label(header, c"")?;
            object_set_flex_grow(score_label, 1)?;
            let (pause, pause_label) =
                Self::button(header, t!(c"controls.pause"), VARIANT_OUTLINE)?;
            let (restart, _) = Self::button(header, t!(c"controls.restart"), VARIANT_OUTLINE)?;

            // The play area has no layout: the field and the buttons are placed
            // by position so that the cell size follows the window size.
            let play = object_create(window)?;
            object_set_background(play, 0, 0, 0)?;
            object_set_border(play, 0, 0, 0, 0)?;
            object_set_padding(play, 0)?;
            object_set_width(play, percentage(100)?)?;
            object_set_flex_grow(play, 1)?;
            object_remove_flag(play, ObjectFlag::Scrollable)?;
            object_remove_flag(play, ObjectFlag::Clickable)?;

            let field = object_create(play)?;
            object_set_surface(field, SURFACE_MUTED)?;
            object_set_padding(field, 0)?;
            object_set_radius(field, 6, 0)?;
            object_set_border(field, BORDER_COLOR, BORDER, BORDER_SIDE_FULL, 0)?;
            object_remove_flag(field, ObjectFlag::Scrollable)?;

            let food = badge_create(field, c"".as_ptr(), VARIANT_DESTRUCTIVE)?;
            object_remove_flag(food, ObjectFlag::Clickable)?;

            let mut arrows = [(0, Direction::Up); 4];
            for (slot, (text, direction)) in arrows.iter_mut().zip([
                // Arrow symbols of the built-in symbol font.
                (c"\u{F077}", Direction::Up),
                (c"\u{F053}", Direction::Left),
                (c"\u{F078}", Direction::Down),
                (c"\u{F054}", Direction::Right),
            ]) {
                let (button, _) = Self::button(play, text, VARIANT_OUTLINE)?;
                *slot = (button, direction);
            }
            let status_label = Self::label(window, c"")?;
            object_set_width(status_label, percentage(100)?)?;
            object_set_text_align(status_label, TextAlign::Center as u32, 0)?;
            object_set_font(status_label, 0, 0)?;

            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.subsec_nanos() ^ elapsed.as_secs() as u32)
                .unwrap_or(1);
            let best_path = storage::path();
            let best = best_path.as_deref().map_or(0, storage::load);
            let mut ui = Self {
                window,
                play,
                field,
                food,
                score_label,
                status_label,
                pause_label,
                pause,
                restart,
                arrows,
                layout: layout::compute(1, 1),
                play_size: (0, 0),
                handles: [0; MAXIMUM_LENGTH],
                first: 0,
                count: 0,
                spare: [0; MAXIMUM_LENGTH],
                spare_count: 0,
                game: Game::new(now),
                seed: now,
                best,
                saved_best: best,
                best_path,
                mode: Mode::Ready,
                swipe: SwipeTracker::new(),
                next_tick: Instant::now(),
                ticks_since_size_check: 0,
                audio: Audio::open().ok(),
                measurement: measure.then(Measurement::default),
                calls: 0,
            };
            ui.measure_play_area()?;
            ui.apply_layout()?;
            ui.begin_game()?;
            Ok(ui)
        }
    }

    unsafe fn container(
        parent: ObjectHandle,
        flow: FlexFlow,
        padding: i32,
    ) -> wasm::Result<ObjectHandle> {
        unsafe {
            let object = object_create(parent)?;
            object_set_background(object, 0, 0, 0)?;
            object_set_border(object, 0, 0, 0, 0)?;
            object_set_padding(object, padding)?;
            object_set_width(object, percentage(100)?)?;
            object_set_flex_flow(object, flow)?;
            object_remove_flag(object, ObjectFlag::Scrollable)?;
            Ok(object)
        }
    }

    unsafe fn label(parent: ObjectHandle, text: &CStr) -> wasm::Result<ObjectHandle> {
        unsafe {
            let label = label_create(parent)?;
            label_set_text(label, text.as_ptr())?;
            Ok(label)
        }
    }

    /// Create a button and return it with its label.
    unsafe fn button(
        parent: ObjectHandle,
        text: &CStr,
        variant: u32,
    ) -> wasm::Result<(ObjectHandle, ObjectHandle)> {
        unsafe {
            let button = button_create(parent)?;
            object_set_theme_variant(button, variant)?;
            object_set_min_max_size(button, 0, 16384, 0, 16384, 0)?;
            object_set_height(button, 32)?;
            object_set_padding(button, wasm::layout::INSET)?;
            let label = Self::label(button, text)?;
            object_align(label, Align::Center, 0, 0)?;
            Ok((button, label))
        }
    }

    fn set_label(&self, label: ObjectHandle, text: &str) -> wasm::Result<()> {
        let text = CString::new(text).map_err(|_| -1)?;
        unsafe { label_set_text(label, text.as_ptr()) }
    }

    fn show_score(&self) -> wasm::Result<()> {
        let text = t!("status.score", score = self.game.score(), best = self.best).to_string();
        self.set_label(self.score_label, &text)
    }

    fn show_mode(&self) -> wasm::Result<()> {
        let status = match self.mode {
            Mode::Ready => t!(c"status.ready"),
            Mode::Running => c"",
            Mode::Paused => t!(c"status.paused"),
            Mode::Over => t!(c"status.game_over"),
        };
        let pause = if self.mode == Mode::Paused {
            t!(c"controls.resume")
        } else {
            t!(c"controls.pause")
        };
        unsafe {
            label_set_text(self.status_label, status.as_ptr())?;
            label_set_text(self.pause_label, pause.as_ptr())
        }
    }

    /// Read the size of the play area. Returns whether it changed.
    fn measure_play_area(&mut self) -> wasm::Result<bool> {
        unsafe {
            object_update_layout(self.window)?;
            let size = (object_get_width(self.play)?, object_get_height(self.play)?);
            let changed = size != self.play_size;
            self.play_size = size;
            Ok(changed)
        }
    }

    /// Place every object for the current play area. This is the full update:
    /// it runs at the start and after a resize.
    fn apply_layout(&mut self) -> wasm::Result<()> {
        self.layout = layout::compute(self.play_size.0, self.play_size.1);
        let layout = self.layout;
        unsafe {
            object_set_pos(self.field, layout.field_x, layout.field_y)?;
            object_set_size(self.field, layout.field_width, layout.field_height)?;
            let button = layout.button - 4;
            for (index, (handle, _)) in self.arrows.iter().enumerate() {
                // The cross: up on the top row, then left, down and right.
                let (column, row) = [(1, 0), (0, 1), (1, 1), (2, 1)][index];
                object_set_size(*handle, button, button)?;
                object_set_pos(
                    *handle,
                    layout.pad_x + column * layout.button + 2,
                    layout.pad_y + row * layout.button + 2,
                )?;
            }
            let size = layout.object_size();
            object_set_size(self.food, size, size)?;
            let food = self.game.food();
            let (x, y) = layout.object_position(food.x, food.y);
            object_set_pos(self.food, x, y)?;
            for index in 0..self.count {
                let handle = self.handles[(self.first + index) % MAXIMUM_LENGTH];
                object_set_size(handle, size, size)?;
                let cell = self.game.segment(index);
                let (x, y) = layout.object_position(cell.x, cell.y);
                object_set_pos(handle, x, y)?;
            }
            for &handle in &self.spare[..self.spare_count] {
                object_set_size(handle, size, size)?;
            }
        }
        Ok(())
    }

    /// Start a new game and draw it completely. The line shows the three
    /// initial segments, reusing hidden objects of the earlier game.
    fn begin_game(&mut self) -> wasm::Result<()> {
        for index in 0..self.count {
            let slot = (self.first + index) % MAXIMUM_LENGTH;
            let handle = self.handles[slot];
            self.handles[slot] = 0;
            unsafe { object_add_flag(handle, ObjectFlag::Hidden)? };
            self.spare[self.spare_count] = handle;
            self.spare_count += 1;
        }
        self.first = 0;
        self.count = 0;
        self.seed = self
            .seed
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        self.game = Game::new(self.seed);
        for index in 0..self.game.length() {
            let cell = self.game.segment(index);
            self.add_segment(cell.x, cell.y)?;
        }
        let food = self.game.food();
        let (x, y) = self.layout.object_position(food.x, food.y);
        unsafe { object_set_pos(self.food, x, y)? };
        self.mode = Mode::Ready;
        self.swipe.end();
        self.show_score()?;
        self.show_mode()
    }

    /// Put a segment object at the head. It reuses a hidden object or creates a
    /// new one. The call count of the tick includes these calls.
    fn add_segment(&mut self, x: u8, y: u8) -> wasm::Result<()> {
        let (x, y) = self.layout.object_position(x, y);
        let handle = unsafe {
            if self.spare_count > 0 {
                self.spare_count -= 1;
                let handle = self.spare[self.spare_count];
                object_remove_flag(handle, ObjectFlag::Hidden)?;
                self.calls += 1;
                handle
            } else {
                // The segments share the theme style of the LED. They have no
                // local style except size and position.
                let handle = led_create(self.field)?;
                object_remove_flag(handle, ObjectFlag::Clickable)?;
                let size = self.layout.object_size();
                object_set_size(handle, size, size)?;
                self.calls += 3;
                handle
            }
        };
        unsafe { object_set_pos(handle, x, y)? };
        self.calls += 1;
        self.push_segment(handle);
        Ok(())
    }

    fn push_segment(&mut self, handle: ObjectHandle) {
        self.handles[(self.first + self.count) % MAXIMUM_LENGTH] = handle;
        self.count += 1;
    }

    /// Update the objects for one step: move the tail object to the new head,
    /// or add a segment when the line grew, and move the food when it was eaten.
    fn render(&mut self, step: Step) -> wasm::Result<()> {
        if step.outcome == Outcome::Collided {
            return Ok(());
        }
        if step.grew {
            self.add_segment(step.head.x, step.head.y)?;
        } else {
            let tail = self.handles[self.first];
            self.handles[self.first] = 0;
            self.first = (self.first + 1) % MAXIMUM_LENGTH;
            self.count -= 1;
            let (x, y) = self.layout.object_position(step.head.x, step.head.y);
            unsafe { object_set_pos(tail, x, y)? };
            self.calls += 1;
            self.push_segment(tail);
        }
        if step.outcome == Outcome::Ate {
            let (x, y) = self.layout.object_position(step.food.x, step.food.y);
            unsafe { object_set_pos(self.food, x, y)? };
            self.calls += 1;
        }
        Ok(())
    }

    fn tick(&mut self, now: Instant) -> wasm::Result<()> {
        self.calls = 0;
        let measuring = self.measurement.is_some();
        let start = measuring.then(Instant::now);
        let step = self.game.step();
        let logic_end = measuring.then(Instant::now);
        self.render(step)?;
        if let (Some(start), Some(logic_end), Some(measurement)) =
            (start, logic_end, self.measurement.as_mut())
        {
            let end = Instant::now();
            measurement.record_tick(
                micros(logic_end - start),
                micros(end - logic_end),
                self.calls,
            );
        }
        let period = Duration::from_millis(self.game.tick_period_milliseconds().into());
        self.next_tick += period;
        if self.next_tick < now {
            // The loop fell behind by more than one period. Do not run several
            // ticks at once to catch up.
            self.next_tick = now + period;
        }
        match step.outcome {
            Outcome::Moved => {}
            Outcome::Ate => {
                if let Some(audio) = self.audio.as_mut() {
                    audio.play(tone::EAT);
                }
                if self.game.score() > self.best {
                    self.best = self.game.score();
                }
                self.show_score()?;
            }
            Outcome::Collided => self.end_game()?,
        }
        self.ticks_since_size_check += 1;
        if self.ticks_since_size_check >= SIZE_CHECK_TICKS {
            self.ticks_since_size_check = 0;
            self.resize()?;
        }
        Ok(())
    }

    fn end_game(&mut self) -> wasm::Result<()> {
        self.mode = Mode::Over;
        self.save_best();
        if let Some(audio) = self.audio.as_mut() {
            audio.play(tone::GAME_OVER);
        }
        self.show_score()?;
        self.show_mode()
    }

    fn save_best(&mut self) {
        if let Some(path) = self.best_path.as_deref()
            && self.best > self.saved_best
            // A failed save keeps the game running. The score stays in memory.
            && storage::save(path, self.best).is_ok()
        {
            self.saved_best = self.best;
        }
    }

    /// Draw everything again when the play area changed.
    fn resize(&mut self) -> wasm::Result<()> {
        if self.measure_play_area()? {
            self.apply_layout()?;
        }
        Ok(())
    }

    fn command(&mut self, command: Command) -> wasm::Result<()> {
        match command {
            Command::Turn(direction) => match self.mode {
                Mode::Ready => {
                    self.mode = Mode::Running;
                    self.game.turn(direction);
                    self.next_tick = Instant::now()
                        + Duration::from_millis(self.game.tick_period_milliseconds().into());
                    self.show_mode()?;
                }
                Mode::Running => {
                    self.game.turn(direction);
                }
                Mode::Paused | Mode::Over => {}
            },
            Command::TogglePause => match self.mode {
                Mode::Ready | Mode::Paused => {
                    self.mode = Mode::Running;
                    self.next_tick = Instant::now()
                        + Duration::from_millis(self.game.tick_period_milliseconds().into());
                    self.show_mode()?;
                }
                Mode::Running => {
                    self.mode = Mode::Paused;
                    self.show_mode()?;
                }
                Mode::Over => {}
            },
            Command::Restart => {
                self.save_best();
                self.begin_game()?;
            }
        }
        Ok(())
    }

    fn event(&mut self, event: EventRecord) -> wasm::Result<Flow> {
        let EventRecord {
            kind,
            target,
            flags,
            key,
            x,
            y,
            ..
        } = event;
        if kind == EVENT_CLOSE_REQUESTED {
            return Ok(Flow::Exit);
        }
        if kind == EventCode::Key as u32 && flags & EVENT_HAS_KEY != 0 {
            if let Some(command) = command_from_key(key) {
                self.command(command)?;
            }
        } else if kind == EventCode::Clicked as u32 {
            if target == self.pause {
                self.command(Command::TogglePause)?;
            } else if target == self.restart {
                self.command(Command::Restart)?;
            } else if let Some(&(_, direction)) =
                self.arrows.iter().find(|(button, _)| *button == target)
            {
                self.command(Command::Turn(direction))?;
            }
        } else if kind == EventCode::SizeChanged as u32 {
            if target == self.window || target == self.play {
                self.resize()?;
            }
        } else if target == self.field && flags & EVENT_HAS_POINTER != 0 {
            if kind == EventCode::Pressed as u32 {
                self.swipe.begin(x, y);
            } else if kind == EventCode::Pressing as u32 {
                // A swipe needs two cells of movement.
                if let Some(direction) = self.swipe.update(x, y, 2 * self.layout.cell) {
                    self.command(Command::Turn(direction))?;
                }
            }
        }
        if target == self.field
            && (kind == EventCode::Released as u32 || kind == EventCode::PressLost as u32)
        {
            self.swipe.end();
        }
        Ok(Flow::Continue)
    }

    /// Return how long to wait for an event, in milliseconds.
    fn timeout(&self) -> u32 {
        let audio = self.audio.as_ref().is_some_and(Audio::is_playing);
        let tick = if self.mode == Mode::Running {
            // Round up, so that the wait does not end before the tick is due.
            let remaining = self.next_tick.saturating_duration_since(Instant::now());
            Some(
                remaining
                    .as_micros()
                    .div_ceil(1000)
                    .min(u128::from(u32::MAX - 1)) as u32,
            )
        } else {
            None
        };
        match (tick, audio) {
            (Some(tick), true) => tick.min(AUDIO_POLL_MILLISECONDS),
            (Some(tick), false) => tick,
            (None, true) => AUDIO_POLL_MILLISECONDS,
            (None, false) => WAIT_WITHOUT_TIME_LIMIT,
        }
    }

    fn finish(mut self) -> wasm::Result<()> {
        self.save_best();
        if let Some(measurement) = self.measurement {
            println!("{measurement}");
            // Linear memory never shrinks, so its size at exit is the peak. Xila
            // guests link with pages of one byte (`wasm_guest_build`).
            println!(
                "guest memory: {} bytes",
                core::arch::wasm32::memory_size::<0>()
            );
        }
        unsafe { object_delete(self.window) }
    }
}

fn micros(duration: Duration) -> u32 {
    u32::try_from(duration.as_micros()).unwrap_or(u32::MAX)
}
