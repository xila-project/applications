use crate::storage;
use embedded_i18n::t;
use std::{
    ffi::CStr,
    io::Write,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use tile_merge::game::{CELLS, Direction, Game, SIDE};
use wasm::*;

include!(concat!(env!("OUT_DIR"), "/shortcut_icon.rs"));

const BOARD_COLOR: u32 = 0x203539;
const ALL_BORDER_SIDES: u32 = 0x0f;
/// `LV_LAYOUT_GRID`.
const LAYOUT_GRID: u32 = 2;
/// Background and text colours for each tile rank (the base 2 logarithm of the
/// value). Rank 0 is an empty cell. Ranks above the last entry use the last one.
const TILE_COLORS: [(u32, u32); 12] = [
    (0x31474b, 0xf3f8f6),
    (0xbbe8d6, 0x15372e),
    (0x76cebe, 0x15372e),
    (0x268477, 0xffffff),
    (0x3e647f, 0xffffff),
    (0x584b80, 0xffffff),
    (0x813e66, 0xffffff),
    (0xe8c36e, 0x352809),
    (0xe39a4f, 0x352809),
    (0xc8553d, 0xffffff),
    (0x8f2d56, 0xffffff),
    (0xf4e285, 0x352809),
];

#[derive(Clone, Copy)]
struct Cell {
    tile: ObjectHandle,
    label: ObjectHandle,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Ready,
    ConfirmRestart,
    GameOver,
}

struct Interface {
    window: ObjectHandle,
    viewport: ObjectHandle,
    board: ObjectHandle,
    cells: [Cell; CELLS],
    score: ObjectHandle,
    best: ObjectHandle,
    restart: ObjectHandle,
    status: ObjectHandle,
    shown_status: Option<Status>,
    press: Option<(i32, i32)>,
    game: Game,
    best_score: u64,
    saved_score: u64,
    score_path: Option<PathBuf>,
}

pub fn run() -> wasm::Result<()> {
    require_graphics(GUEST_MINIMUM_MINOR, FEATURE_GRAPHICS)?;
    let mut interface = unsafe { Interface::new()? };
    loop {
        let event = wait_for_window_event(interface.window, WAIT_WITHOUT_TIME_LIMIT)?;
        if let Some(event) = event
            && !unsafe { interface.handle_event(event)? }
        {
            return Ok(());
        }
    }
}

impl Interface {
    unsafe fn new() -> wasm::Result<Self> {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(1, |elapsed| {
                elapsed.as_secs() as u32 ^ elapsed.subsec_nanos()
            });
        let game = Game::new(seed);
        let score_path = std::env::var_os("XILA_APPLICATION_DATA")
            .map(|directory| PathBuf::from(directory).join("best.score"));
        let best_score = score_path.as_deref().map_or(0, storage::read);

        unsafe {
            let window = window_create()?;
            window_set_icon(window, ICON_TEXT.as_ptr(), ICON_COLOR)?;
            window_set_caption(window, APPLICATION_NAME.as_ptr(), 0)?;
            object_set_font(window, 1, 0)?;
            object_remove_flag(window, ObjectFlag::Scrollable)?;
            object_set_padding(window, 4)?;
            object_set_flex_flow(window, FlexFlow::Column)?;

            let header = container(window, FlexFlow::Row)?;
            object_set_height(header, 40)?;
            object_set_flex_align(
                header,
                FlexAlign::SpaceEvenly,
                FlexAlign::Center,
                FlexAlign::Center,
            )?;
            let score = counter(header, t!(c"scores.current"))?;
            let best = counter(header, t!(c"scores.best"))?;
            set_number(score, 0)?;
            set_number(best, best_score)?;

            let restart = button_create(header)?;
            object_set_padding(restart, layout::INSET)?;
            object_set_size(restart, size_content(), 36)?;
            let restart_label = label(restart, t!(c"controls.restart"))?;
            object_align(restart_label, Align::Center, 0, 0)?;

            let viewport = container(window, FlexFlow::Row)?;
            object_set_flex_grow(viewport, 1)?;
            // A swipe can start in the margin around the board.
            object_add_flag(viewport, ObjectFlag::Clickable)?;
            object_add_flag(viewport, ObjectFlag::PressLock)?;
            object_set_flex_align(
                viewport,
                FlexAlign::Center,
                FlexAlign::Center,
                FlexAlign::Center,
            )?;
            let board = object_create(viewport)?;
            object_add_flag(board, ObjectFlag::Clickable)?;
            object_add_flag(board, ObjectFlag::PressLock)?;
            object_remove_flag(board, ObjectFlag::Scrollable)?;
            object_set_background(board, BOARD_COLOR, 255, 0)?;
            object_set_border(board, 0, 0, 0, 0)?;
            object_set_padding(board, 2)?;
            object_set_radius(board, 6, 0)?;
            object_set_layout(board, LAYOUT_GRID)?;
            let fraction = grid_fr(1)?;
            let tracks = [fraction, fraction, fraction, fraction, COORD_MAX];
            object_set_grid_dsc_array(board, tracks.as_ptr(), tracks.as_ptr())?;

            let mut cells = [Cell { tile: 0, label: 0 }; CELLS];
            for (index, cell) in cells.iter_mut().enumerate() {
                let tile = object_create(board)?;
                object_remove_flag(tile, ObjectFlag::Clickable)?;
                object_remove_flag(tile, ObjectFlag::Scrollable)?;
                object_set_padding(tile, 0)?;
                object_set_border(tile, BOARD_COLOR, 2, ALL_BORDER_SIDES, 0)?;
                object_set_radius(tile, 5, 0)?;
                object_set_grid_cell(
                    tile,
                    GridAlign::Stretch,
                    (index % SIDE) as i32,
                    1,
                    GridAlign::Stretch,
                    (index / SIDE) as i32,
                    1,
                )?;
                let label = label(tile, c"")?;
                object_align(label, Align::Center, 0, 0)?;
                *cell = Cell { tile, label };
                paint_cell(*cell, game.tiles()[index])?;
            }

            let status = label(window, c"")?;
            object_set_width(status, percentage(100)?)?;
            object_set_font(status, 0, 0)?;
            // The confirmation text can need two lines on a narrow screen.
            object_set_height(status, size_content())?;
            object_set_text_align(status, TextAlign::Center as u32, 0)?;

            let mut interface = Self {
                window,
                viewport,
                board,
                cells,
                score,
                best,
                restart,
                status,
                shown_status: None,
                press: None,
                game,
                best_score,
                saved_score: best_score,
                score_path,
            };
            interface.resize_board()?;
            interface.show_status(Status::Ready)?;
            Ok(interface)
        }
    }

    unsafe fn handle_event(&mut self, event: EventRecord) -> wasm::Result<bool> {
        unsafe {
            match event.kind {
                EVENT_CLOSE_REQUESTED => {
                    self.save_best();
                    object_delete(self.window)?;
                    return Ok(false);
                }
                kind if kind == EventCode::SizeChanged as u32 && event.target == self.window => {
                    self.press = None;
                    self.resize_board()?;
                }
                kind if kind == EventCode::Clicked as u32 && event.target == self.restart => {
                    self.restart()?;
                }
                kind if kind == EventCode::Key as u32 && event.flags & EVENT_HAS_KEY != 0 => {
                    if let Some(direction) = arrow(event.key) {
                        self.play(direction)?;
                    } else if event.key == KEY_ESC
                        && self.shown_status == Some(Status::ConfirmRestart)
                    {
                        self.show_status(Status::Ready)?;
                    }
                }
                _ if event.target == self.board || event.target == self.viewport => {
                    self.handle_pointer(event)?
                }
                _ => {}
            }
            Ok(true)
        }
    }

    unsafe fn handle_pointer(&mut self, event: EventRecord) -> wasm::Result<()> {
        let position = (event.flags & EVENT_HAS_POINTER != 0).then_some((event.x, event.y));
        match event.kind {
            kind if kind == EventCode::Pressed as u32 => self.press = position,
            kind if kind == EventCode::PressLost as u32 => self.press = None,
            kind if kind == EventCode::Released as u32 => {
                if let Some((start, end)) = self.press.take().zip(position)
                    && let Some(direction) = swipe(start, end)
                {
                    unsafe { self.play(direction)? };
                }
            }
            _ => {}
        }
        Ok(())
    }

    unsafe fn restart(&mut self) -> wasm::Result<()> {
        unsafe {
            if !self.game.is_over() && self.shown_status != Some(Status::ConfirmRestart) {
                return self.show_status(Status::ConfirmRestart);
            }
            self.save_best();
            let previous = *self.game.tiles();
            self.game.restart();
            self.refresh_cells(previous)?;
            set_number(self.score, 0)?;
            self.show_status(Status::Ready)
        }
    }

    unsafe fn play(&mut self, direction: Direction) -> wasm::Result<()> {
        unsafe {
            if self.shown_status == Some(Status::ConfirmRestart) {
                self.show_status(Status::Ready)?;
            }
            let previous = *self.game.tiles();
            let previous_score = self.game.score();
            if !self.game.play(direction) {
                return Ok(());
            }
            self.refresh_cells(previous)?;

            let score = self.game.score();
            if score != previous_score {
                set_number(self.score, score)?;
            }
            if score > self.best_score {
                self.best_score = score;
                set_number(self.best, score)?;
            }

            // Write the best score only at game over, restart and close, not
            // after each move, to limit flash writes.
            if self.game.is_over() {
                self.save_best();
                self.show_status(Status::GameOver)?;
            }
            Ok(())
        }
    }

    fn save_best(&mut self) {
        if self.saved_score != self.best_score
            && let Some(path) = &self.score_path
            && storage::write(path, self.best_score).is_ok()
        {
            self.saved_score = self.best_score;
        }
    }

    unsafe fn resize_board(&self) -> wasm::Result<()> {
        unsafe {
            object_update_layout(self.window)?;
            let side = object_get_width(self.viewport)?
                .min(object_get_height(self.viewport)?)
                .max(1);
            object_set_size(self.board, side, side)
        }
    }

    unsafe fn refresh_cells(&self, previous: [u32; CELLS]) -> wasm::Result<()> {
        for (index, (&old, &new)) in previous.iter().zip(self.game.tiles()).enumerate() {
            if old != new {
                unsafe { paint_cell(self.cells[index], new)? };
            }
        }
        Ok(())
    }

    unsafe fn show_status(&mut self, status: Status) -> wasm::Result<()> {
        if self.shown_status != Some(status) {
            let text = match status {
                Status::Ready => t!(c"status.ready"),
                Status::ConfirmRestart => t!(c"status.confirm_restart"),
                Status::GameOver => t!(c"status.game_over"),
            };
            unsafe { label_set_text(self.status, text.as_ptr())? };
            self.shown_status = Some(status);
        }
        Ok(())
    }
}

fn arrow(key: u32) -> Option<Direction> {
    match key {
        KEY_LEFT => Some(Direction::Left),
        KEY_RIGHT => Some(Direction::Right),
        KEY_UP => Some(Direction::Up),
        KEY_DOWN => Some(Direction::Down),
        _ => None,
    }
}

fn swipe(start: (i32, i32), end: (i32, i32)) -> Option<Direction> {
    let horizontal = end.0.saturating_sub(start.0);
    let vertical = end.1.saturating_sub(start.1);
    let width = horizontal.unsigned_abs();
    let height = vertical.unsigned_abs();
    if width.max(height) < 14 {
        return None;
    }
    Some(if width >= height {
        if horizontal < 0 {
            Direction::Left
        } else {
            Direction::Right
        }
    } else if vertical < 0 {
        Direction::Up
    } else {
        Direction::Down
    })
}

unsafe fn container(parent: ObjectHandle, flow: FlexFlow) -> wasm::Result<ObjectHandle> {
    unsafe {
        let object = object_create(parent)?;
        object_set_background(object, 0, 0, 0)?;
        object_set_border(object, 0, 0, 0, 0)?;
        object_set_padding(object, 0)?;
        object_remove_flag(object, ObjectFlag::Clickable)?;
        object_remove_flag(object, ObjectFlag::Scrollable)?;
        object_set_width(object, percentage(100)?)?;
        object_set_flex_flow(object, flow)?;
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

unsafe fn counter(parent: ObjectHandle, title: &CStr) -> wasm::Result<ObjectHandle> {
    unsafe {
        let column = container(parent, FlexFlow::Column)?;
        object_set_size(column, size_content(), size_content())?;
        object_set_flex_align(
            column,
            FlexAlign::Center,
            FlexAlign::Center,
            FlexAlign::Center,
        )?;
        label(column, title)?;
        label(column, c"")
    }
}

unsafe fn set_number(label: ObjectHandle, value: u64) -> wasm::Result<()> {
    // A u64 uses at most 20 decimal digits. The unused final byte stays zero.
    let mut text = [0; 21];
    write!(&mut text[..20], "{value}").map_err(|_| -1)?;
    unsafe { label_set_text(label, text.as_ptr().cast()) }
}

unsafe fn paint_cell(cell: Cell, value: u32) -> wasm::Result<()> {
    let rank = value.checked_ilog2().unwrap_or(0) as usize;
    let (background, foreground) = TILE_COLORS[rank.min(TILE_COLORS.len() - 1)];
    unsafe {
        object_set_background(cell.tile, background, 255, 0)?;
        object_set_text_color(cell.label, foreground, 0)?;
        if value == 0 {
            label_set_text(cell.label, c"".as_ptr())
        } else {
            set_number(cell.label, u64::from(value))
        }
    }
}
