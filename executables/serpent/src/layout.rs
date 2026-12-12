//! Placement of the playing field and the direction buttons for a window size.

use crate::game::{HEIGHT, WIDTH};

/// Space between the field and the direction buttons, in pixels.
pub const GAP: i32 = 8;
/// Width of the field border, in pixels.
pub const BORDER: i32 = 2;
/// The direction buttons form a cross of three columns and two rows.
pub const BUTTON_COLUMNS: i32 = 3;
pub const BUTTON_ROWS: i32 = 2;

/// Positions, in pixels, relative to the playing area of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// Edge length of a cell.
    pub cell: i32,
    /// Edge length of a direction button.
    pub button: i32,
    pub field_x: i32,
    pub field_y: i32,
    /// Outer size of the field, border included.
    pub field_width: i32,
    pub field_height: i32,
    /// Top left corner of the direction cross.
    pub pad_x: i32,
    pub pad_y: i32,
}

impl Layout {
    /// Gap between the border of a cell and its object, so that adjacent
    /// segments stay distinct. Zero for cells that are too small to spare it.
    pub const fn inset(&self) -> i32 {
        if self.cell >= 8 { 1 } else { 0 }
    }

    /// Edge length of the object of a cell.
    pub const fn object_size(&self) -> i32 {
        self.cell - 2 * self.inset()
    }

    /// Position of the object of a cell, relative to the field content.
    pub const fn object_position(&self, x: u8, y: u8) -> (i32, i32) {
        (
            x as i32 * self.cell + self.inset(),
            y as i32 * self.cell + self.inset(),
        )
    }
}

/// Compute the layout for a playing area. The direction buttons go beside the
/// field when that gives larger cells, and below it otherwise.
pub fn compute(width: i32, height: i32) -> Layout {
    let width = width.max(1);
    let height = height.max(1);
    let button = (width.min(height) / 6).clamp(28, 44);
    let pad_width = BUTTON_COLUMNS * button;
    let pad_height = BUTTON_ROWS * button;
    let fit = |available_width: i32, available_height: i32| {
        ((available_width - 2 * BORDER) / WIDTH as i32)
            .min((available_height - 2 * BORDER) / HEIGHT as i32)
            .max(1)
    };
    let beside = fit(width - pad_width - GAP, height);
    let below = fit(width, height - pad_height - GAP);
    let (cell, is_beside) = if beside > below {
        (beside, true)
    } else {
        (below, false)
    };
    let field_width = WIDTH as i32 * cell + 2 * BORDER;
    let field_height = HEIGHT as i32 * cell + 2 * BORDER;
    if is_beside {
        let area_width = width - pad_width - GAP;
        Layout {
            cell,
            button,
            field_x: (area_width - field_width).max(0) / 2,
            field_y: (height - field_height).max(0) / 2,
            field_width,
            field_height,
            pad_x: (width - pad_width).max(0),
            pad_y: (height - pad_height).max(0) / 2,
        }
    } else {
        let area_height = height - pad_height - GAP;
        Layout {
            cell,
            button,
            field_x: (width - field_width).max(0) / 2,
            field_y: (area_height - field_height).max(0) / 2,
            field_width,
            field_height,
            pad_x: (width - pad_width).max(0) / 2,
            pad_y: (height - pad_height).max(0),
        }
    }
}
