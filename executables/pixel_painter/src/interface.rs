use crate::storage;
use embedded_i18n::t;
use pixel_painter::drawing::{Drawing, HEIGHT, PALETTE, Viewport, WIDTH};
use std::ffi::{CStr, CString};
use wasm::*;

include!(concat!(env!("OUT_DIR"), "/shortcut_icon.rs"));

struct Interface {
    window: ObjectHandle,
    canvas: ObjectHandle,
    swatches: Vec<ObjectHandle>,
    controls: Vec<(ObjectHandle, u32)>,
    // Compact views are created once; hiding them preserves widget handles.
    pages: [ObjectHandle; 3],
    navigation: Vec<ObjectHandle>,
    slider: ObjectHandle,
    brush_label: ObjectHandle,
    path: String,
    picker: Option<ObjectHandle>,
    picker_mode: Option<FilePickerMode>,
    status: ObjectHandle,
    drawing: Drawing,
    color: u8,
    brush: u8,
    revision: u64,
    confirm_open: Option<u64>,
    confirm_close: Option<u64>,
}

pub fn run() -> wasm::Result<()> {
    let mut ui = unsafe { Interface::new()? };
    loop {
        let mut repaint = ui.poll_picker()?;
        let mut queue_empty = false;
        for _ in 0..32 {
            let Some(EventRecord {
                kind: code,
                target,
                flags,
                x,
                y,
                width,
                height,
                ..
            }) = next_window_event(ui.window)?
            else {
                queue_empty = true;
                break;
            };
            if code == EVENT_CLOSE_REQUESTED {
                if !ui.drawing.is_dirty() || ui.confirm_close == Some(ui.revision) {
                    unsafe {
                        object_delete(ui.window)?;
                    }
                    return Ok(());
                }
                ui.status(t!("warnings.unsaved_close_again"))?;
                ui.confirm_close = Some(ui.revision);
            } else if ui.picker_mode.is_some() {
                continue;
            } else if target == ui.canvas {
                if code == EventCode::Pressed as u32 || code == EventCode::Pressing as u32 {
                    if flags & EVENT_HAS_POINTER != 0
                        && let Some((x, y)) = Viewport::new(0, 0, width, height).map(x, y)
                    {
                        if code == EventCode::Pressed as u32 {
                            ui.drawing.begin_stroke(x, y, ui.color, ui.brush);
                        } else {
                            ui.drawing.continue_stroke(x, y, ui.color, ui.brush);
                        }
                        ui.revision = ui.revision.wrapping_add(1);
                        repaint = true;
                    } else {
                        ui.drawing.interrupt_stroke();
                    }
                } else if code == EventCode::Released as u32 || code == EventCode::PressLost as u32
                {
                    ui.drawing.end_stroke();
                }
            } else if code == EventCode::ValueChanged as u32 && target == ui.slider {
                // The drawing engine uses odd, centered square brushes.
                ui.brush = (unsafe { range_get_value(ui.slider)? } as u8) * 2 - 1;
                let text = CString::new(format!("{}: {} px", t!("controls.brush"), ui.brush))
                    .map_err(|_| -1)?;
                unsafe { label_set_text(ui.brush_label, text.as_ptr())? };
            } else if code == EventCode::Clicked as u32 {
                if let Some(index) = ui.swatches.iter().position(|&button| button == target) {
                    ui.color = index as u8;
                    ui.drawing.end_stroke();
                    unsafe { ui.select_color()? };
                }
                if let Some((_, action)) = ui.controls.iter().find(|(button, _)| *button == target)
                {
                    let action = *action;
                    ui.drawing.end_stroke();
                    match action {
                        0 => {
                            ui.drawing.undo();
                            ui.revision = ui.revision.wrapping_add(1);
                            repaint = true;
                        }
                        1 => {
                            ui.drawing.clear();
                            ui.revision = ui.revision.wrapping_add(1);
                            repaint = true;
                        }
                        2 => ui.choose_path(FilePickerMode::SaveFile)?,
                        3 => ui.choose_path(FilePickerMode::OpenFile)?,
                        10..=12 => unsafe { ui.show_page((action - 10) as usize)? },
                        _ => (),
                    }
                }
            }
        }
        if repaint {
            ui.upload()?;
        }
        if queue_empty {
            let timeout = if ui.picker_mode.is_some() {
                16
            } else {
                WAIT_WITHOUT_TIME_LIMIT
            };
            wait_window_event(ui.window, timeout)?;
        }
    }
}

impl Interface {
    unsafe fn new() -> wasm::Result<Self> {
        unsafe {
            require_graphics(GUEST_MINIMUM_MINOR, FEATURE_GRAPHICS | FEATURE_FILE_BROWSER)?;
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
            // Wide displays show the undo button at the right edge. The compact
            // header starts at the left: buttons that do not fit must not push
            // the first ones out of the window.
            let main = if compact {
                FlexAlign::Start
            } else {
                FlexAlign::End
            };
            object_set_flex_align(header, main, FlexAlign::Center, FlexAlign::Center)?;
            let mut controls = Vec::new();
            let mut navigation = Vec::new();
            if compact {
                for (index, text) in [
                    t!(c"controls.paint"),
                    t!(c"controls.tools"),
                    t!(c"controls.file"),
                ]
                .into_iter()
                .enumerate()
                {
                    let button = Self::button(header, text, 2)?;
                    object_set_flex_grow(button, 1)?;
                    controls.push((button, 10 + index as u32));
                    navigation.push(button);
                }
            }
            let undo = Self::button(header, t!(c"controls.undo"), 2)?;
            controls.push((undo, 0));

            let body = Self::container(
                window,
                if compact {
                    FlexFlow::Column
                } else {
                    FlexFlow::Row
                },
                0,
            )?;
            object_set_flex_grow(body, 1)?;
            if !compact {
                object_set_padding(body, 8)?;
            }
            let panel = if compact {
                Self::container(body, FlexFlow::Column, 0)?
            } else {
                let card = card_create(body)?;
                object_set_flex_flow(card, FlexFlow::Column)?;
                object_remove_flag(card, ObjectFlag::Scrollable)?;
                card
            };
            if compact {
                object_set_height(panel, percentage(100)?)?;
                object_add_flag(panel, ObjectFlag::Hidden)?;
            } else {
                object_set_width(panel, 184)?;
                object_set_height(panel, percentage(100)?)?;
                object_set_padding(panel, 8)?;
            }
            let tools = Self::container(panel, FlexFlow::Column, 4)?;
            object_set_height(tools, size_content())?;
            let palette = Self::container(tools, FlexFlow::Row, 4)?;
            object_set_height(palette, if compact { 38 } else { 80 })?;
            object_set_layout(palette, 2)?;
            let fr = grid_fr(1)?;
            let mut columns = vec![fr; if compact { 8 } else { 4 }];
            columns.push(COORD_MAX);
            let rows = if compact {
                vec![fr, COORD_MAX]
            } else {
                vec![fr, fr, COORD_MAX]
            };
            object_set_grid_dsc_array(palette, columns.as_ptr(), rows.as_ptr())?;
            let mut swatches = Vec::new();
            for (index, &color) in PALETTE.iter().enumerate() {
                let button = button_create(palette)?;
                object_set_min_max_size(button, 0, 16384, 0, 16384, 0)?;
                object_set_padding(button, 5)?;
                let count = if compact { 8 } else { 4 };
                object_set_grid_cell(
                    button,
                    GridAlign::Stretch,
                    (index % count) as i32,
                    1,
                    GridAlign::Stretch,
                    (index / count) as i32,
                    1,
                )?;
                let chip = object_create(button)?;
                object_set_size(chip, percentage(100)?, percentage(100)?)?;
                object_set_background(chip, color, 255, 0)?;
                object_set_border(chip, 0, 0, 0, 0)?;
                object_set_padding(chip, 0)?;
                object_remove_flag(chip, ObjectFlag::Clickable)?;
                object_remove_flag(chip, ObjectFlag::Scrollable)?;
                swatches.push(button);
            }
            let brush_row = Self::container(tools, FlexFlow::Row, 8)?;
            object_set_height(brush_row, 32)?;
            let brush_label = Self::label(brush_row, c"")?;
            let slider = slider_create(brush_row)?;
            range_set_range(slider, 1, 3)?;
            range_set_value(slider, 1, false)?;
            object_set_flex_grow(slider, 1)?;
            object_set_height(slider, 8)?;
            object_set_flex_align(
                brush_row,
                FlexAlign::Start,
                FlexAlign::Center,
                FlexAlign::Center,
            )?;
            if !compact {
                object_set_flex_flow(brush_row, FlexFlow::Column)?;
                object_set_height(brush_row, 64)?;
                object_set_width(slider, percentage(85)?)?;
                object_set_flex_grow(slider, 0)?;
            }
            let clear = Self::button(tools, t!(c"controls.clear"), 4)?;
            object_set_width(clear, percentage(100)?)?;
            controls.push((clear, 1));
            let files = Self::container(if compact { body } else { panel }, FlexFlow::Column, 4)?;
            object_set_height(
                files,
                if compact {
                    percentage(100)?
                } else {
                    size_content()
                },
            )?;
            object_add_flag(files, ObjectFlag::Scrollable)?;
            if compact {
                object_add_flag(files, ObjectFlag::Hidden)?;
            }
            Self::label(files, t!(c"controls.file"))?;
            let mut file = std::env::args()
                .nth(1)
                .filter(|path| path.starts_with('/') && !path.ends_with('/') && path.len() < 1024);
            // The argument is the path to save to only if no file is there or
            // the file opens. A save must not replace a file that did not open.
            let path = file
                .take_if(|file| storage::is_missing(file))
                .or_else(storage::default_path)
                .unwrap_or_else(|| "/drawing.xpnt".into());
            for (text, action, variant) in [
                (t!(c"controls.open"), 3, 2),
                (t!(c"controls.save_as"), 2, 0),
            ] {
                let button = Self::button(files, text, variant)?;
                object_set_width(button, percentage(100)?)?;
                controls.push((button, action));
            }
            let canvas = indexed_canvas_create(body, WIDTH as u16, HEIGHT as u16)?;
            object_set_flex_grow(canvas, 1)?;
            if compact {
                object_set_width(canvas, percentage(100)?)?;
            } else {
                object_set_height(canvas, percentage(100)?)?;
                object_set_width(canvas, 0)?;
            }
            object_remove_flag(canvas, ObjectFlag::Scrollable)?;
            let status = Self::label(window, c"")?;
            object_set_width(status, percentage(100)?)?;
            object_set_text_align(status, TextAlign::Center as u32, 0)?;
            object_set_font(status, 0, 0)?;
            let mut ui = Self {
                window,
                canvas,
                swatches,
                controls,
                pages: if compact {
                    [canvas, panel, files]
                } else {
                    [0; 3]
                },
                navigation,
                slider,
                brush_label,
                path,
                picker: None,
                picker_mode: None,
                status,
                drawing: Drawing::new(),
                color: 1,
                brush: 1,
                revision: 0,
                confirm_open: None,
                confirm_close: None,
            };
            let text = CString::new(format!("{}: 1 px", t!("controls.brush"))).map_err(|_| -1)?;
            label_set_text(brush_label, text.as_ptr())?;
            ui.select_color()?;
            if compact {
                ui.show_page(0)?;
            }
            ui.status(t!("status.ready_white_erases"))?;
            if let Some(file) = file {
                ui.open(&file)?;
            }
            ui.upload()?;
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

    unsafe fn button(
        parent: ObjectHandle,
        text: &CStr,
        variant: u32,
    ) -> wasm::Result<ObjectHandle> {
        unsafe {
            let button = button_create(parent)?;
            object_set_theme_variant(button, variant)?;
            object_set_min_max_size(button, 0, 16384, 0, 16384, 0)?;
            object_set_height(button, 32)?;
            object_set_padding(button, layout::INSET)?;
            let label = Self::label(button, text)?;
            object_align(label, Align::Center, 0, 0)?;
            Ok(button)
        }
    }

    unsafe fn select_color(&self) -> wasm::Result<()> {
        unsafe {
            for (index, &button) in self.swatches.iter().enumerate() {
                object_set_theme_variant(button, if index == self.color as usize { 0 } else { 2 })?;
            }
            Ok(())
        }
    }

    unsafe fn show_page(&mut self, selected: usize) -> wasm::Result<()> {
        unsafe {
            for (index, &page) in self.pages.iter().enumerate() {
                if selected == index {
                    object_remove_flag(page, ObjectFlag::Hidden)?;
                } else {
                    object_add_flag(page, ObjectFlag::Hidden)?;
                }
                object_set_theme_variant(
                    self.navigation[index],
                    if selected == index { 0 } else { 2 },
                )?;
            }
            Ok(())
        }
    }

    fn status(&self, text: &str) -> wasm::Result<()> {
        let text = CString::new(text).map_err(|_| -1)?;
        unsafe { label_set_text(self.status, text.as_ptr().cast_mut()) }
    }

    fn upload(&self) -> wasm::Result<()> {
        let pixel_count = u32::try_from(self.drawing.pixels().len()).map_err(|_| -1)?;
        let palette_count = u32::try_from(PALETTE.len()).map_err(|_| -1)?;
        unsafe {
            indexed_canvas_set_pixels(
                self.canvas,
                self.drawing.pixels().as_ptr(),
                pixel_count,
                PALETTE.as_ptr(),
                palette_count,
            )
        }
    }

    fn choose_path(&mut self, mode: FilePickerMode) -> wasm::Result<()> {
        if mode == FilePickerMode::OpenFile
            && self.drawing.is_dirty()
            && self.confirm_open != Some(self.revision)
        {
            self.confirm_open = Some(self.revision);
            return self.status(t!("warnings.unsaved_open_again"));
        }
        self.confirm_open = None;
        let initial = CString::new(self.path.as_str()).map_err(|_| -1)?;
        unsafe {
            if let Some(picker) = self.picker {
                file_picker_reset(picker, mode as u32, initial.as_ptr())?;
            } else {
                self.picker = Some(file_picker_create(
                    self.window,
                    mode as u32,
                    initial.as_ptr(),
                )?);
            }
        }
        self.picker_mode = Some(mode);
        Ok(())
    }

    /// Load the drawing at `path`. Returns whether the canvas changed. A file
    /// that is not a drawing keeps the current drawing.
    fn open(&mut self, path: &str) -> wasm::Result<bool> {
        match storage::read(path) {
            Ok(bytes) if self.drawing.replace_from_bytes(&bytes).is_ok() => {
                self.path = path.into();
                self.revision = self.revision.wrapping_add(1);
                self.status(t!("status.opened"))?;
                return Ok(true);
            }
            Ok(_) => self.status(t!("errors.invalid_file_drawing_preserved"))?,
            Err(_) => self.status(t!("errors.open_failed"))?,
        }
        Ok(false)
    }

    fn poll_picker(&mut self) -> wasm::Result<bool> {
        let (Some(picker), Some(mode)) = (self.picker, self.picker_mode) else {
            return Ok(false);
        };
        let status = unsafe { file_picker_get_status(picker)? };
        if status == FilePickerStatus::Pending as u32 {
            return Ok(false);
        }
        self.picker_mode = None;
        if status != FilePickerStatus::Selected as u32 {
            return Ok(false);
        }
        let mut buffer = Vec::new();
        let path = read_graphics_string(&mut buffer, |output, capacity, required| unsafe {
            file_picker_get_path(picker, output, capacity, required)
        })?
        .to_str()
        .map_err(|_| -1)?;
        if mode == FilePickerMode::OpenFile {
            return self.open(path);
        } else if storage::write(path, &self.drawing.encode()).is_ok() {
            self.path = path.into();
            self.drawing.mark_saved();
            self.status(t!("status.saved"))?;
        } else {
            self.status(t!("errors.save_failed_drawing_preserved"))?;
        }
        Ok(false)
    }
}
