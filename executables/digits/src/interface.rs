use crate::device::{Classifier, Prediction};
use embedded_i18n::t;
use pixel_painter::drawing::{Drawing, HEIGHT, Viewport, WIDTH};
use std::ffi::CString;
use wasm::*;

include!(concat!(env!("OUT_DIR"), "/shortcut_icon.rs"));

struct Interface {
    window: ObjectHandle,
    canvas: ObjectHandle,
    actions: ObjectHandle,
    result: ObjectHandle,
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
                        ui.drawing.end_stroke();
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

impl Interface {
    unsafe fn new() -> wasm::Result<Self> {
        unsafe {
            require_graphics(GUEST_MINIMUM_MINOR, FEATURE_GRAPHICS)?;
            let window = window_create()?;
            window_set_icon(window, ICON_TEXT.as_ptr(), ICON_COLOR)?;
            let _ = window_set_caption(window, APPLICATION_NAME.as_ptr(), 0);
            object_set_flex_flow(window, FlexFlow::Column)?;
            object_set_padding(window, 4)?;
            let title = label_create(window)?;
            label_set_text(title, t!(c"app.title").as_ptr().cast_mut())?;
            let actions = buttonmatrix_create(window)?;
            object_set_width(actions, percentage(100)?)?;
            object_set_height(actions, 38)?;
            let action_map = [
                t!(c"controls.recognize").as_ptr(),
                t!(c"controls.undo").as_ptr(),
                t!(c"controls.clear").as_ptr(),
                c"".as_ptr(),
            ];
            buttonmatrix_set_map(actions, action_map.as_ptr())?;
            let canvas = indexed_canvas_create(window, WIDTH as u16, HEIGHT as u16)?;
            object_set_width(canvas, percentage(100)?)?;
            object_set_flex_grow(canvas, 1)?;
            let result = label_create(window)?;
            object_set_width(result, percentage(100)?)?;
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
                drawing: Drawing::new(),
                classifier,
                palette: [0x101216, 0xffffff],
                _actions: action_map,
            };
            ui.upload()?;
            ui.status(initial_status)?;
            Ok(ui)
        }
    }

    fn status(&self, text: &str) -> wasm::Result<()> {
        let text = CString::new(text).map_err(|_| -1)?;
        unsafe { label_set_text(self.result, text.as_ptr().cast_mut()) }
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
                let top_percent = digits::percentage(scores[0].1);
                let second_percent = digits::percentage(scores[1].1);
                let third_percent = digits::percentage(scores[2].1);
                let tenths = digits::tenths_of_milliseconds(inference);
                let mut text = format!(
                    "{}: {} ({}%)\n{}: {} {}%   {} {}%   {} {}%\n{}: {}.{} ms",
                    t!("results.digit"),
                    scores[0].0,
                    top_percent,
                    t!("results.scores"),
                    scores[0].0,
                    top_percent,
                    scores[1].0,
                    second_percent,
                    scores[2].0,
                    third_percent,
                    t!("results.inference"),
                    tenths / 10,
                    tenths % 10
                );
                if let Some(backend) = classifier.backend() {
                    text.push_str(&format!("   {}: {backend}", t!("results.backend")));
                }
                self.status(&text)
            }
            Err(error) => {
                eprintln!("Digits inference: {error}");
                self.classifier = None;
                self.status(t!("errors.inference"))
            }
        }
    }
}
