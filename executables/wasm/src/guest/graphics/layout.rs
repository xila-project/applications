//! Compact application layouts. Distances are in display pixels.
use crate::*;

pub const GAP: i32 = 4;
pub const INSET: i32 = 8;
pub const ACTION: i32 = 40;

/// A transparent flex group. The guest padding call also sets both gaps.
pub fn group(parent: ObjectHandle, flow: FlexFlow, spacing: i32) -> Result<ObjectHandle> {
    unsafe {
        let group = object_create(parent)?;
        object_set_background(group, 0, 0, 0)?;
        object_set_border(group, 0, 0, 0, 0)?;
        object_set_padding(group, spacing)?;
        object_set_size(group, percentage(100)?, size_content())?;
        object_remove_flag(group, ObjectFlag::Scrollable)?;
        object_set_flex_flow(group, flow)?;
        object_set_flex_align(
            group,
            FlexAlign::Start,
            FlexAlign::Center,
            FlexAlign::Center,
        )?;
        Ok(group)
    }
}

/// A row for the context of the view, such as a status, at the left and the
/// actions at the right. The first child that grows pushes the actions right.
/// Applications show no row only to repeat their own name.
pub fn bar(window: ObjectHandle) -> Result<ObjectHandle> {
    group(window, FlexFlow::Row, GAP)
}

/// Place cards in equal columns. A separate grid for each row lets a long
/// dashboard exceed the host limit of 31 tracks per axis.
pub struct CardGrid {
    parent: ObjectHandle,
    columns: i32,
    next: i32,
    row: ObjectHandle,
}

impl CardGrid {
    pub fn new(parent: ObjectHandle, columns: i32) -> Self {
        Self {
            parent,
            columns: columns.clamp(1, 3),
            next: 0,
            row: 0,
        }
    }

    pub fn card(&mut self, span: i32, minimum_height: i32) -> Result<ObjectHandle> {
        let span = span.clamp(1, self.columns);
        unsafe {
            if self.row == 0 || self.next + span > self.columns {
                self.next = 0;
                self.row = group(self.parent, FlexFlow::Row, GAP)?;
                let mut columns = [grid_fr(1)?; 4];
                columns[self.columns as usize] = COORD_MAX;
                // LV_GRID_CONTENT follows the tallest translated card.
                let rows = [COORD_MAX - 101, COORD_MAX];
                object_set_layout(self.row, 2)?;
                object_set_grid_dsc_array(self.row, columns.as_ptr(), rows.as_ptr())?;
            }
            let card = card_create(self.row)?;
            object_set_height(card, size_content())?;
            object_set_grid_cell(
                card,
                GridAlign::Stretch,
                self.next,
                span,
                GridAlign::Start,
                0,
                1,
            )?;
            object_set_flex_flow(card, FlexFlow::Column)?;
            object_set_padding(card, INSET)?;
            object_remove_flag(card, ObjectFlag::Scrollable)?;
            object_set_min_max_size(card, 0, 16_384, minimum_height, 16_384, 0)?;
            self.next += span;
            Ok(card)
        }
    }
}
