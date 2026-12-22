use crate::device::{Classifier, Prediction};
use embedded_i18n::t;
use pixel_painter::drawing::{Drawing, HEIGHT, Viewport, WIDTH};
use std::ffi::CString;
use wasm::*;

include!(concat!(env!("OUT_DIR"), "/shortcut_icon.rs"));

/// Background of the drawing, also used around it: the `card` color of the
/// zinc dark theme palette, like the result card beside it. The canvas
/// palette and the canvas object use the same value, so that the space
/// around the scaled drawing has the color of the drawing.
const BACKGROUND: u32 = 0x18181b;
/// Ink of the drawing: white, the `background` color of the zinc light theme
/// palette.
const INK: u32 = 0xffffff;
/// Font identifiers of the guest graphics interface.
const FONT_SMALL: u32 = 0;
const FONT_MEDIUM: u32 = 1;
const FONT_EXTRA_LARGE: u32 = 3;

struct Interface {
    window: ObjectHandle,
    canvas: ObjectHandle,
    actions: ObjectHandle,
    result: ObjectHandle,
    prediction: ObjectHandle,
    digit: ObjectHandle,
    scores: [(ObjectHandle, ObjectHandle, ObjectHandle); 3],
    drawing: Drawing,
    classifier: Option<Classifier>,
    // White ink on black, matching the tensor preview and MNIST polarity.
    palette: [u32; 2],
    _actions: [*const i8; 4],
}

pub fn run() -> wasm::Result<()> {
    let mut ui = unsafe { Interface::new()? };
    loop {
        let (mut repaint, mut predict) = (false, false);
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
                unsafe {
                    object_delete(ui.window)?;
                }
                return Ok(());
            }
            if target == ui.canvas {
                if code == EventCode::Pressed as u32 || code == EventCode::Pressing as u32 {
                    if flags & EVENT_HAS_POINTER != 0
                        && let Some((x, y)) = Viewport::new(0, 0, width, height).map(x, y)
                    {
                        if code == EventCode::Pressed as u32 {
                            ui.drawing.begin_stroke(x, y, 1, 5);
                        } else {
                            ui.drawing.continue_stroke(x, y, 1, 5);
                        }
                        repaint = true;
                        ui.status(t!("status.drawing"))?;
                    } else {
                        ui.drawing.interrupt_stroke();
                    }
                } else if code == EventCode::Released as u32 || code == EventCode::PressLost as u32
                {
                    ui.drawing.end_stroke();
                    predict = true;
                }
            } else if target == ui.actions && code == EventCode::Clicked as u32 {
                ui.drawing.end_stroke();
                match unsafe { buttonmatrix_get_selected_button(ui.actions)? } {
                    0 => {
                        predict = true;
                    }
                    1 => {
                        ui.drawing.undo();
                        repaint = true;
                        predict = true;
                    }
                    2 => {
                        ui.drawing.clear();
                        repaint = true;
                        predict = true;
                    }
                    _ => {}
                }
            }
        }
        if repaint {
            ui.upload()?;
        }
        if predict {
            ui.predict()?;
        }
        if queue_empty {
            wait_window_event(ui.window, WAIT_WITHOUT_TIME_LIMIT)?;
        }
    }
}

fn set_label(label: ObjectHandle, text: &str) -> wasm::Result<()> {
    let text = CString::new(text).map_err(|_| -1)?;
    unsafe { label_set_text(label, text.as_ptr()) }
}

impl Interface {
    unsafe fn new() -> wasm::Result<Self> {
        unsafe {
            require_graphics(GUEST_MINIMUM_MINOR, FEATURE_GRAPHICS)?;
            let window = window_create()?;
            window_set_icon(window, ICON_TEXT.as_ptr(), ICON_COLOR)?;
            let _ = window_set_caption(window, APPLICATION_NAME.as_ptr(), 0);
            object_set_flex_flow(window, FlexFlow::Column)?;
            object_set_padding(window, layout::INSET)?;
            let actions = buttonmatrix_create(window)?;
            object_set_width(actions, percentage(100)?)?;
            object_set_height(actions, layout::ACTION)?;
            let action_map = [
                t!(c"controls.recognize").as_ptr(),
                t!(c"controls.undo").as_ptr(),
                t!(c"controls.clear").as_ptr(),
                c"".as_ptr(),
            ];
            buttonmatrix_set_map(actions, action_map.as_ptr())?;
            object_update_layout(window)?;
            let stacked = digits::stacked_canvas_height(
                object_get_width(window)?,
                object_get_height(window)?,
                // The body group pads the canvas with the gap.
                object_get_width(actions)? - 2 * layout::GAP,
            );
            let body = layout::group(
                window,
                if stacked.is_some() {
                    FlexFlow::Column
                } else {
                    FlexFlow::Row
                },
                layout::GAP,
            )?;
            if stacked.is_none() {
                object_set_flex_grow(body, 1)?;
            }
            let canvas = indexed_canvas_create(body, WIDTH as u16, HEIGHT as u16)?;
            // The scaled drawing keeps its aspect ratio: fill the space beside
            // it with the drawing background, so that no other band shows.
            object_set_background(canvas, BACKGROUND, 255, 0)?;
            if let Some(height) = stacked {
                object_set_size(canvas, percentage(100)?, height)?;
            } else {
                object_set_size(canvas, 0, percentage(100)?)?;
                object_set_flex_grow(canvas, 1)?;
            }
            let panel = card_create(body)?;
            object_set_size(
                panel,
                if stacked.is_some() {
                    percentage(100)?
                } else {
                    174
                },
                if stacked.is_some() {
                    size_content()
                } else {
                    percentage(100)?
                },
            )?;
            object_set_padding(panel, layout::INSET)?;
            object_set_flex_flow(panel, FlexFlow::Column)?;
            object_set_flex_align(
                panel,
                FlexAlign::Center,
                FlexAlign::Center,
                FlexAlign::Center,
            )?;
            let prediction = layout::group(panel, FlexFlow::Column, 0)?;
            let digit = label_create(prediction)?;
            object_set_font(digit, FONT_EXTRA_LARGE, 0)?;
            let mut scores = [(0, 0, 0); 3];
            for score in &mut scores {
                let row = layout::group(prediction, FlexFlow::Row, layout::GAP)?;
                let number = label_create(row)?;
                object_set_width(number, 14)?;
                let bar = bar_create(row)?;
                object_set_size(bar, 0, 8)?;
                object_set_flex_grow(bar, 1)?;
                let percent = label_create(row)?;
                object_set_width(percent, 46)?;
                object_set_text_align(percent, TextAlign::Right as u32, 0)?;
                *score = (number, bar, percent);
            }
            let result = label_create(panel)?;
            object_set_width(result, percentage(100)?)?;
            object_set_text_align(result, TextAlign::Center as u32, 0)?;
            for object in [canvas, actions] {
                object_add_flag(object, ObjectFlag::EventBubble)?;
            }
            let (classifier, initial_status) = match Classifier::open() {
                Ok(classifier) => (Some(classifier), t!("status.ready")),
                Err(crate::device::OpenError::LoaderMissing(error)) => {
                    eprintln!("Digits loader missing: {error}");
                    (None, t!("errors.loader_missing"))
                }
                Err(crate::device::OpenError::LoadFailed(error)) => {
                    eprintln!("Digits model load failed: {error}");
                    (None, t!("errors.load_failed"))
                }
            };
            let ui = Self {
                window,
                canvas,
                actions,
                result,
                prediction,
                digit,
                scores,
                drawing: Drawing::new(),
                classifier,
                palette: [BACKGROUND, INK],
                _actions: action_map,
            };
            ui.upload()?;
            ui.status(initial_status)?;
            Ok(ui)
        }
    }

    fn status(&self, text: &str) -> wasm::Result<()> {
        unsafe {
            object_add_flag(self.prediction, ObjectFlag::Hidden)?;
            object_set_font(self.result, FONT_MEDIUM, 0)?;
            set_label(self.result, text)
        }
    }

    fn upload(&self) -> wasm::Result<()> {
        let pixel_count = u32::try_from(self.drawing.pixels().len()).map_err(|_| -1)?;
        let palette_count = u32::try_from(self.palette.len()).map_err(|_| -1)?;
        unsafe {
            indexed_canvas_set_pixels(
                self.canvas,
                self.drawing.pixels().as_ptr(),
                pixel_count,
                self.palette.as_ptr(),
                palette_count,
            )
        }
    }

    fn predict(&mut self) -> wasm::Result<()> {
        let Some(input) = digits::prepare(self.drawing.pixels()) else {
            let status_msg = if self.classifier.is_some() {
                t!("status.ready")
            } else {
                match Classifier::open() {
                    Ok(classifier) => {
                        self.classifier = Some(classifier);
                        t!("status.ready")
                    }
                    Err(crate::device::OpenError::LoaderMissing(_)) => t!("errors.loader_missing"),
                    Err(crate::device::OpenError::LoadFailed(_)) => t!("errors.load_failed"),
                }
            };
            return self.status(status_msg);
        };
        if self.classifier.is_none() {
            match Classifier::open() {
                Ok(classifier) => self.classifier = Some(classifier),
                Err(crate::device::OpenError::LoaderMissing(error)) => {
                    eprintln!("Digits loader missing: {error}");
                    return self.status(t!("errors.loader_missing"));
                }
                Err(crate::device::OpenError::LoadFailed(error)) => {
                    eprintln!("Digits model load failed: {error}");
                    return self.status(t!("errors.load_failed"));
                }
            }
        }
        let Some(classifier) = self.classifier.as_mut() else {
            return self.status(t!("errors.unavailable"));
        };
        match classifier.predict(&input) {
            Ok(Prediction {
                top: scores,
                inference,
            }) => {
                let tenths = digits::tenths_of_milliseconds(inference);
                let mut text = format!(
                    "{}: {}.{} ms",
                    t!("results.inference"),
                    tenths / 10,
                    tenths % 10
                );
                if let Some(backend) = classifier.backend() {
                    text.push_str(&format!("\n{}: {backend}", t!("results.backend")));
                }
                unsafe {
                    set_label(self.digit, &scores[0].0.to_string())?;
                    for ((number, bar, percent), (digit, probability)) in
                        self.scores.into_iter().zip(scores)
                    {
                        let value = digits::percentage(probability);
                        set_label(number, &digit.to_string())?;
                        range_set_value(bar, value as i32, false)?;
                        set_label(percent, &format!("{value}%"))?;
                    }
                    object_remove_flag(self.prediction, ObjectFlag::Hidden)?;
                    object_set_font(self.result, FONT_SMALL, 0)?;
                }
                set_label(self.result, &text)
            }
            Err(error) => {
                eprintln!("Digits inference: {error}");
                self.classifier = None;
                self.status(t!("errors.inference"))
            }
        }
    }
}
