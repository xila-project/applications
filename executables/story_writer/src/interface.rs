use crate::device::{Model, OpenError};
use embedded_i18n::t;
use std::{ffi::CString, io, time::Instant};
use story_writer::{
    Generation, TEMPERATURE, TOP_P, VOCABULARY,
    sampler::Sampler,
    tokenizer::{BEGINNING_OF_TEXT, Tokenizer},
};
use wasm::*;

include!(concat!(env!("OUT_DIR"), "/shortcut_icon.rs"));

/// Button indices of the action bar.
const WRITE: u32 = 0;
const STOP: u32 = 1;
/// Font identifier of the guest graphics interface for the small font.
const FONT_SMALL: u32 = 0;
/// Longest prompt, in bytes. Each token covers at least one byte. The encoder adds the
/// beginning of text token and a leading space, so a prompt of at most 125 bytes gives at most
/// 127 tokens, which fit in the caches of the model. The text area counts characters, so
/// `start` enforces the byte limit.
const PROMPT_LENGTH: usize = 125;

/// The files that the shortcut passes after `--`.
struct Paths {
    model: String,
    tokenizer: String,
}

impl Paths {
    fn from_arguments() -> Option<Self> {
        let arguments: Vec<String> = std::env::args().collect();
        let find = |suffix: &str| {
            arguments
                .iter()
                .find(|argument| argument.ends_with(suffix))
                .cloned()
        };
        Some(Self {
            model: find(".tflite")?,
            tokenizer: find(".bin")?,
        })
    }
}

/// A story being written: the generation state, the text and the time of the first token.
struct Writing {
    generation: Generation,
    text: Vec<u8>,
    started: Option<Instant>,
    tokens: u32,
}

struct Interface {
    window: ObjectHandle,
    prompt: ObjectHandle,
    actions: ObjectHandle,
    story: ObjectHandle,
    status: ObjectHandle,
    paths: Option<Paths>,
    tokenizer: Option<Tokenizer>,
    model: Option<Model>,
    sampler: Sampler,
    writing: Option<Writing>,
    buffer: Vec<u8>,
    _actions: [*const i8; 3],
}

pub fn run() -> wasm::Result<()> {
    let mut ui = unsafe { Interface::new()? };
    loop {
        // While a story is being written, handle the waiting events and then compute one token.
        let mut queue_empty = false;
        for _ in 0..16 {
            let Some(EventRecord {
                kind: code, target, ..
            }) = next_window_event(ui.window)?
            else {
                queue_empty = true;
                break;
            };
            if code == EVENT_CLOSE_REQUESTED {
                unsafe { object_delete(ui.window)? };
                return Ok(());
            }
            if target == ui.actions && code == EventCode::Clicked as u32 {
                match unsafe { buttonmatrix_get_selected_button(ui.actions)? } {
                    WRITE => ui.start()?,
                    STOP => ui.stop(t!("status.stopped"))?,
                    _ => {}
                }
            }
        }
        if ui.writing.is_some() {
            ui.step()?;
        } else if queue_empty {
            wait_window_event(ui.window, WAIT_WITHOUT_TIME_LIMIT)?;
        }
    }
}

fn set_text(label: ObjectHandle, text: &str) -> wasm::Result<()> {
    let text = CString::new(text.replace('\0', "")).map_err(|_| -1)?;
    unsafe { label_set_text(label, text.as_ptr().cast_mut()) }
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
            let prompt = textarea_create(window)?;
            textarea_set_one_line(prompt, true)?;
            textarea_set_max_length(prompt, PROMPT_LENGTH as u32)?;
            textarea_set_text(prompt, t!(c"prompt.default").as_ptr())?;
            object_set_width(prompt, percentage(100)?)?;
            let actions = buttonmatrix_create(window)?;
            object_set_width(actions, percentage(100)?)?;
            object_set_height(actions, 38)?;
            let action_map = [
                t!(c"controls.write").as_ptr(),
                t!(c"controls.stop").as_ptr(),
                c"".as_ptr(),
            ];
            buttonmatrix_set_map(actions, action_map.as_ptr())?;
            let page = card_create(window)?;
            object_set_width(page, percentage(100)?)?;
            object_set_flex_grow(page, 1)?;
            object_set_padding(page, layout::INSET)?;
            let story = label_create(page)?;
            object_set_width(story, percentage(100)?)?;
            label_set_text(story, c"".as_ptr())?;
            let status = label_create(window)?;
            object_set_font(status, FONT_SMALL, 0)?;
            object_set_width(status, percentage(100)?)?;
            object_add_flag(actions, ObjectFlag::EventBubble)?;
            let seed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |time| time.as_nanos() as u64);
            let ui = Self {
                window,
                prompt,
                actions,
                story,
                status,
                paths: Paths::from_arguments(),
                tokenizer: None,
                model: None,
                sampler: Sampler::new(TEMPERATURE, TOP_P, seed),
                writing: None,
                buffer: Vec::new(),
                _actions: action_map,
            };
            set_text(ui.status, t!("status.ready"))?;
            Ok(ui)
        }
    }

    /// Load the tokenizer and the model the first time a story starts. Returns the message of
    /// a failure.
    fn load(&mut self) -> core::result::Result<(), &'static str> {
        let Some(paths) = &self.paths else {
            return Err(t!("errors.files_missing"));
        };
        if self.tokenizer.is_none() {
            let data = std::fs::read(&paths.tokenizer).map_err(|error| {
                eprintln!("Story Writer tokenizer: {error}");
                t!("errors.files_missing")
            })?;
            self.tokenizer =
                Some(Tokenizer::parse(&data, VOCABULARY).ok_or(t!("errors.load_failed"))?);
        }
        if self.model.is_none() {
            let model = Model::open(&paths.model).map_err(|error| {
                eprintln!("Story Writer model: {error}");
                match error {
                    OpenError::FileMissing(_) => t!("errors.files_missing"),
                    OpenError::LoaderMissing(_) => t!("errors.loader_missing"),
                    OpenError::LoadFailed(ref error)
                        if error.kind() == io::ErrorKind::OutOfMemory =>
                    {
                        t!("errors.out_of_memory")
                    }
                    OpenError::LoadFailed(_) => t!("errors.load_failed"),
                }
            })?;
            self.model = Some(model);
        }
        Ok(())
    }

    fn start(&mut self) -> wasm::Result<()> {
        if self.writing.is_some() {
            return Ok(());
        }
        let mut prompt =
            read_graphics_string(&mut self.buffer, |output, capacity, required| unsafe {
                textarea_get_text(self.prompt, output, capacity, required)
            })?
            .to_string_lossy()
            .trim()
            .to_owned();
        // The text area limit counts characters, not bytes: cut at the byte limit.
        prompt.truncate(prompt.floor_char_boundary(PROMPT_LENGTH));
        set_text(self.status, t!("status.loading"))?;
        if let Err(message) = self.load() {
            return set_text(self.status, message);
        }
        let (Some(tokenizer), Some(model)) = (&self.tokenizer, &self.model) else {
            return Ok(());
        };
        self.writing = Some(Writing {
            generation: Generation::new(tokenizer, &prompt, model.cache_length()),
            text: prompt.into_bytes(),
            started: None,
            tokens: 0,
        });
        self.show_story()?;
        set_text(self.status, t!("status.writing"))
    }

    /// Compute one token and show it.
    fn step(&mut self) -> wasm::Result<()> {
        let (Some(writing), Some(model), Some(tokenizer)) =
            (&mut self.writing, &mut self.model, &self.tokenizer)
        else {
            return Ok(());
        };
        let (token, position) = writing.generation.input();
        let logits = match model.step(token, position) {
            Ok(logits) => logits,
            Err(error) => {
                eprintln!("Story Writer inference: {error}");
                // The caches may hold a half-written row: load the model again next time.
                self.model = None;
                return self.stop(t!("errors.inference"));
            }
        };
        if !writing.generation.in_prompt() && writing.started.is_none() {
            writing.started = Some(Instant::now());
        }
        if let Some((previous, token)) = writing.generation.advance(logits, &mut self.sampler)
            && token != BEGINNING_OF_TEXT
        {
            let mut byte = [0];
            writing
                .text
                .extend_from_slice(tokenizer.decode(previous, token, &mut byte));
            writing.tokens += 1;
            self.show_story()?;
        }
        if self
            .writing
            .as_ref()
            .is_some_and(|writing| writing.generation.finished())
        {
            return self.finish();
        }
        Ok(())
    }

    fn show_story(&self) -> wasm::Result<()> {
        match &self.writing {
            Some(writing) => set_text(self.story, &String::from_utf8_lossy(&writing.text)),
            None => Ok(()),
        }
    }

    fn finish(&mut self) -> wasm::Result<()> {
        let Some(writing) = self.writing.take() else {
            return Ok(());
        };
        let milliseconds = writing
            .started
            .map_or(0, |started| started.elapsed().as_millis() as u32)
            / writing.tokens.max(1);
        let text = t!(
            "status.finished",
            tokens = writing.tokens,
            milliseconds = milliseconds
        )
        .to_string();
        set_text(self.status, &text)
    }

    fn stop(&mut self, message: &str) -> wasm::Result<()> {
        self.writing = None;
        set_text(self.status, message)
    }
}
