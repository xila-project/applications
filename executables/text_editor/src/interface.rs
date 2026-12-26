use crate::storage::{self, PAGE_BYTES, Page, WorkingCopy};
use embedded_i18n::t;
use std::{
    ffi::{CStr, CString},
    io::ErrorKind,
    path::Path,
};
use wasm::*;

include!(concat!(env!("OUT_DIR"), "/shortcut_icon.rs"));

struct Interface {
    window: ObjectHandle,
    actions: [ObjectHandle; 7],
    more: ObjectHandle,
    details: ObjectHandle,
    details_open: bool,
    title: ObjectHandle,
    rendered_title: String,
    secondary: ObjectHandle,
    navigation: ObjectHandle,
    compact: bool,
    path: String,
    /// Whether the document came from `path` or was saved there. Only then
    /// does **Save** replace a file.
    stored: bool,
    path_label: ObjectHandle,
    text: ObjectHandle,
    status: ObjectHandle,
    page_label: ObjectHandle,
    working: Option<WorkingCopy>,
    original_page: String,
    page_start: u64,
    page_length: usize,
    dirty: bool,
    revision: u64,
    confirm_open: Option<u64>,
    confirm_close: Option<u64>,
    working_unusable: bool,
    picker: Option<(ObjectHandle, FilePickerMode)>,
    retained_picker: Option<ObjectHandle>,
}

pub fn run() -> wasm::Result<()> {
    let mut ui = unsafe { Interface::new()? };
    loop {
        ui.poll_picker()?;
        let mut queue_empty = false;
        for _ in 0..32 {
            let Some(EventRecord {
                kind: code, target, ..
            }) = next_window_event(ui.window)?
            else {
                queue_empty = true;
                break;
            };
            if code == EVENT_CLOSE_REQUESTED {
                if ui.working_unusable {
                    if ui.confirm_close != Some(ui.revision) {
                        ui.status(t!("errors.edit_failed_close_again"))?;
                        ui.confirm_close = Some(ui.revision);
                        continue;
                    }
                } else if !ui.commit_page()? {
                    continue;
                }
                if !ui.dirty || ui.confirm_close == Some(ui.revision) {
                    unsafe {
                        object_delete(ui.window)?;
                    }
                    return Ok(());
                }
                ui.status(t!("warnings.unsaved_close_again"))?;
                ui.confirm_close = Some(ui.revision);
            } else if ui.picker.is_some() {
                continue;
            } else if code == EventCode::Clicked as u32 && target == ui.more {
                ui.details_open = !ui.details_open;
                unsafe {
                    set_hidden(ui.details, !ui.details_open)?;
                    set_hidden(ui.text, false)?;
                    if ui.compact {
                        set_hidden(ui.secondary, false)?;
                    }
                    set_hidden(ui.navigation, false)?;
                    set_hidden(ui.status, false)?;
                }
            } else if code == EventCode::Clicked as u32
                && let Some(action) = ui.actions.iter().position(|button| *button == target)
            {
                unsafe {
                    object_add_flag(ui.details, ObjectFlag::Hidden)?;
                    set_hidden(ui.text, false)?;
                    if ui.compact {
                        set_hidden(ui.secondary, false)?;
                    }
                    set_hidden(ui.navigation, false)?;
                    set_hidden(ui.status, false)?;
                }
                ui.details_open = false;
                match action {
                    0 => ui.navigate(false)?,
                    1 => ui.navigate(true)?,
                    2 => ui.new_document()?,
                    3 => ui.choose_path(FilePickerMode::OpenFile)?,
                    4 => ui.choose_path(FilePickerMode::SaveFile)?,
                    5 => ui.choose_path(FilePickerMode::Directory)?,
                    6 => ui.save_document(None)?,
                    _ => (),
                }
            } else if code == EventCode::ValueChanged as u32 && target == ui.text {
                if ui.working_unusable {
                    ui.revision = ui.revision.wrapping_add(1);
                    ui.confirm_open = None;
                    ui.confirm_close = None;
                }
                ui.refresh_title()?;
            }
            ui.refresh_title()?;
        }
        if queue_empty {
            let timeout = if ui.picker.is_some() {
                16
            } else {
                WAIT_WITHOUT_TIME_LIMIT
            };
            wait_window_event(ui.window, timeout)?;
        }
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

unsafe fn row(parent: ObjectHandle, height: i32) -> wasm::Result<ObjectHandle> {
    unsafe {
        let row = object_create(parent)?;
        object_set_background(row, 0, 0, 0)?;
        object_set_border(row, 0, 0, 0, 0)?;
        object_set_padding(row, 2)?;
        object_set_size(row, percentage(100)?, height)?;
        object_set_flex_flow(row, FlexFlow::Row)?;
        object_set_flex_align(row, FlexAlign::Start, FlexAlign::Center, FlexAlign::Center)?;
        object_remove_flag(row, ObjectFlag::Scrollable)?;
        Ok(row)
    }
}

unsafe fn action_button(
    parent: ObjectHandle,
    title: &CStr,
    variant: u32,
) -> wasm::Result<ObjectHandle> {
    unsafe {
        let button = button_create(parent)?;
        object_set_theme_variant(button, variant)?;
        object_set_min_max_size(button, 0, 16384, 0, 16384, 0)?;
        object_set_size(button, size_content(), 32)?;
        object_set_padding(button, 6)?;
        let label = label_create(button)?;
        label_set_text(label, title.as_ptr())?;
        object_align(label, Align::Center, 0, 0)?;
        Ok(button)
    }
}

impl Interface {
    unsafe fn new() -> wasm::Result<Self> {
        unsafe {
            require_graphics(GUEST_MINIMUM_MINOR, FEATURE_GRAPHICS | FEATURE_FILE_BROWSER)?;
            let window = window_create()?;
            window_set_icon(window, ICON_TEXT.as_ptr(), ICON_COLOR)?;
            object_set_flex_flow(window, FlexFlow::Column)?;
            object_set_padding(window, 4)?;
            object_remove_flag(window, ObjectFlag::Scrollable)?;
            object_set_font(window, 1, 0)?;
            object_update_layout(window)?;
            let compact = object_get_width(window)? < 560 || object_get_height(window)? < 360;
            let toolbar = row(window, 36)?;
            let title = label_create(toolbar)?;
            label_set_text(title, c"".as_ptr())?;
            let _ = window_set_caption(window, APPLICATION_NAME.as_ptr(), title);
            object_set_width(title, 0)?;
            object_set_font(title, 2, 0)?;
            object_set_height(title, 24)?;
            object_set_flex_grow(title, 1)?;
            let details = row(window, size_content())?;
            object_set_flex_flow(details, FlexFlow::Column)?;
            object_add_flag(details, ObjectFlag::Hidden)?;
            let secondary = if compact { row(details, 36)? } else { toolbar };
            let new = action_button(secondary, t!(c"controls.new_file"), 3)?;
            let open = action_button(secondary, t!(c"controls.open_file"), 3)?;
            let save = action_button(secondary, t!(c"controls.save_file"), 2)?;
            let save_as = action_button(toolbar, t!(c"controls.save_as"), 0)?;
            // The menu symbol of the built-in symbol font.
            let more = action_button(toolbar, c"\u{F00B}", 3)?;
            object_set_width(more, layout::ACTION)?;
            let folder = action_button(
                if compact { secondary } else { details },
                t!(c"controls.choose_folder"),
                3,
            )?;
            let mut file = std::env::args()
                .nth(1)
                .filter(|path| path.starts_with('/') && !path.ends_with('/') && path.len() < 1024);
            // The argument is the current path only if no file is there or the
            // file opens.
            let path = file
                .take_if(|file| storage::is_missing(file))
                .or_else(storage::default_path)
                .unwrap_or_else(|| "/untitled.txt".into());
            let path_label = label_create(details)?;
            object_set_size(path_label, percentage(100)?, 30)?;
            let initial = CString::new(path.as_str()).map_err(|_| -1)?;
            label_set_text(path_label, initial.as_ptr())?;
            let text = textarea_create(window)?;
            textarea_set_max_length(text, PAGE_BYTES as u32)?;
            object_set_width(text, percentage(100)?)?;
            object_set_height(text, 0)?;
            object_set_flex_grow(text, 1)?;
            object_set_font(text, 5, 0)?;
            object_set_min_max_size(text, 0, 16384, 36, 16384, 0)?;
            let navigation = row(window, 28)?;
            let previous = action_button(navigation, t!(c"navigation.previous_page"), 3)?;
            let page_label = label_create(navigation)?;
            label_set_text(page_label, c"".as_ptr())?;
            object_set_width(page_label, 0)?;
            object_set_flex_grow(page_label, 1)?;
            object_set_text_align(page_label, TextAlign::Center as u32, 0)?;
            let next = action_button(navigation, t!(c"navigation.next_page"), 3)?;
            let actions = [previous, next, new, open, save_as, folder, save];
            let status = label_create(window)?;
            label_set_text(status, c"".as_ptr())?;
            object_set_font(status, 0, 0)?;
            object_set_width(status, percentage(100)?)?;
            for object in actions.into_iter().chain([more, text]) {
                object_add_flag(object, ObjectFlag::EventBubble)?;
            }
            let mut ui = Self {
                window,
                actions,
                more,
                details,
                details_open: false,
                title,
                rendered_title: String::new(),
                secondary,
                navigation,
                compact,
                path,
                stored: false,
                path_label,
                text,
                status,
                page_label,
                working: None,
                original_page: String::new(),
                page_start: 0,
                page_length: 0,
                dirty: false,
                revision: 0,
                confirm_open: None,
                confirm_close: None,
                working_unusable: false,
                picker: None,
                retained_picker: None,
            };
            ui.status(t!("file_path.picker_instructions"))?;
            ui.show_page()?;
            if let Some(file) = file {
                ui.open_document(&file)?;
            }
            ui.refresh_title()?;
            Ok(ui)
        }
    }

    fn refresh_title(&mut self) -> wasm::Result<()> {
        let name = Path::new(&self.path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        let modified = self.dirty
            || (self.working.is_some()
                && self.edited_text()?.as_deref() != Some(&self.original_page));
        // Keep long filenames on one line. Truncate at a character boundary.
        let limit = if self.compact { 24 } else { 48 };
        let mut name_text: String = name.chars().take(limit).collect();
        if name.chars().count() > limit {
            name_text.push('…');
        }
        let title = format!("{}{}", if modified { "* " } else { "" }, name_text);
        if title != self.rendered_title {
            let text = CString::new(title.as_str()).map_err(|_| -1)?;
            unsafe {
                label_set_text(self.title, text.as_ptr())?;
            }
            self.rendered_title = title;
        }
        Ok(())
    }

    fn set_path(&mut self, path: String) -> wasm::Result<()> {
        let text = CString::new(path.as_str()).map_err(|_| -1)?;
        unsafe { label_set_text(self.path_label, text.as_ptr())? };
        self.path = path;
        Ok(())
    }

    fn edited_text(&self) -> wasm::Result<Option<String>> {
        let mut buffer = Vec::new();
        let text = read_graphics_string(&mut buffer, |output, capacity, required| unsafe {
            textarea_get_text(self.text, output, capacity, required)
        })?
        .to_str()
        .unwrap_or("");
        if text.len() > PAGE_BYTES || text.contains('\0') {
            return Ok(None);
        }
        Ok(Some(text.to_owned()))
    }

    fn commit_page(&mut self) -> wasm::Result<bool> {
        if self.working_unusable {
            return Ok(false);
        }
        if self.working.is_none() {
            return Ok(true);
        }
        let Some(text) = self.edited_text()? else {
            self.status(t!("errors.page_exceeds_byte_limit"))?;
            return Ok(false);
        };
        if text != self.original_page {
            let result = self.working.as_mut().ok_or(-1)?.replace_page(
                self.page_start,
                self.page_length,
                &text,
            );
            if result.is_err() {
                self.dirty = true;
                self.revision = self.revision.wrapping_add(1);
                self.working_unusable = true;
                self.status(t!("errors.edit_failed_reopen_source"))?;
                return Ok(false);
            }
            self.dirty = true;
            self.revision = self.revision.wrapping_add(1);
            self.show_page()?;
        }
        Ok(true)
    }

    fn navigate(&mut self, forward: bool) -> wasm::Result<()> {
        if !self.commit_page()? {
            return Ok(());
        }
        let Some(working) = self.working.as_mut() else {
            self.status(t!("status.open_or_create_first"))?;
            return Ok(());
        };
        if forward {
            let next = self.page_start + self.page_length as u64;
            if next < working.length() {
                self.page_start = next;
            }
        } else if self.page_start > 0 {
            self.page_start = working
                .previous_page_start(self.page_start)
                .map_err(|_| -1)?;
        }
        self.show_page()?;
        Ok(())
    }

    fn new_document(&mut self) -> wasm::Result<()> {
        if (!self.working_unusable && !self.commit_page()?) || !self.allow_discard()? {
            return Ok(());
        }
        let parent = Path::new(&self.path).parent().ok_or(-1)?;
        match WorkingCopy::create(parent) {
            Ok(working) => {
                self.working = Some(working);
                self.page_start = 0;
                self.page_length = 0;
                self.original_page.clear();
                self.stored = false;
                self.dirty = true;
                self.working_unusable = false;
                self.revision = self.revision.wrapping_add(1);
                self.show_page()?;
                self.status(t!("file_path.new_file_default_name"))?;
            }
            Err(_) => self.status(t!("errors.working_copy_creation_failed"))?,
        }
        Ok(())
    }

    fn choose_path(&mut self, mode: FilePickerMode) -> wasm::Result<()> {
        if self.picker.is_some() {
            return Ok(());
        }
        if mode == FilePickerMode::OpenFile {
            if (!self.working_unusable && !self.commit_page()?) || !self.allow_discard()? {
                return Ok(());
            }
        } else if mode == FilePickerMode::SaveFile {
            if self.working_unusable {
                return self.status(t!("errors.edit_failed_reopen_source"));
            }
            if !self.commit_page()? {
                return Ok(());
            }
            if self.working.is_none() {
                return self.status(t!("status.open_or_create_first"));
            }
        }
        let initial = if mode == FilePickerMode::Directory {
            Path::new(&self.path)
                .parent()
                .and_then(Path::to_str)
                .unwrap_or("/")
        } else {
            &self.path
        };
        let initial = CString::new(initial).map_err(|_| -1)?;
        unsafe {
            let picker = if let Some(picker) = self.retained_picker {
                file_picker_reset(picker, mode as u32, initial.as_ptr())?;
                picker
            } else {
                let picker = file_picker_create(self.window, mode as u32, initial.as_ptr())?;
                self.retained_picker = Some(picker);
                picker
            };
            self.picker = Some((picker, mode));
        }
        Ok(())
    }

    fn poll_picker(&mut self) -> wasm::Result<()> {
        let Some((picker, mode)) = self.picker else {
            return Ok(());
        };
        let status = unsafe { file_picker_get_status(picker)? };
        if status == FilePickerStatus::Pending as u32 {
            return Ok(());
        }
        self.picker = None;
        if status != FilePickerStatus::Selected as u32 {
            return Ok(());
        }
        let mut buffer = Vec::new();
        let selected = read_graphics_string(&mut buffer, |output, capacity, required| unsafe {
            file_picker_get_path(picker, output, capacity, required)
        })?
        .to_str()
        .map_err(|_| -1)?;
        match mode {
            FilePickerMode::OpenFile => self.open_document(selected),
            FilePickerMode::SaveFile => self.save_document(Some(selected.into())),
            FilePickerMode::Directory => {
                let Some(destination) = storage::new_path(selected) else {
                    return self.status(t!("errors.folder_path_too_long"));
                };
                self.set_path(destination)?;
                self.stored = false;
                self.status(t!("status.folder_selected"))
            }
        }
    }

    fn open_document(&mut self, path: &str) -> wasm::Result<()> {
        // choose_path checked dirty-document consent before opening the picker.
        match WorkingCopy::open(path) {
            Ok(working) => {
                self.set_path(path.into())?;
                self.working = Some(working);
                self.page_start = 0;
                self.page_length = 0;
                self.original_page.clear();
                self.stored = true;
                self.dirty = false;
                self.working_unusable = false;
                self.revision = self.revision.wrapping_add(1);
                self.show_page()?;
                self.status(t!("status.opened"))?;
            }
            Err(error) if error.kind() == ErrorKind::InvalidData => {
                self.status(t!("errors.not_text"))?
            }
            Err(_) => self.status(t!("errors.open_failed"))?,
        }
        Ok(())
    }

    fn save_document(&mut self, destination: Option<String>) -> wasm::Result<()> {
        if self.working_unusable {
            self.status(t!("errors.edit_failed_reopen_source"))?;
            return Ok(());
        }
        if !self.commit_page()? {
            return Ok(());
        }
        // The user named a destination in the file browser.
        let replace = destination.is_some() || self.stored;
        let path = destination.as_deref().unwrap_or(&self.path);
        let save_result = match self.working.as_mut() {
            Some(working) => working.save_to(path, replace),
            None => return self.status(t!("status.open_or_create_first")),
        };
        match save_result {
            Ok(()) => {
                if let Some(path) = destination {
                    self.set_path(path)?;
                }
                self.stored = true;
                self.dirty = false;
                self.revision = self.revision.wrapping_add(1);
                self.status(t!("status.saved"))?;
            }
            Err(error) if !replace && error.kind() == ErrorKind::AlreadyExists => {
                self.choose_path(FilePickerMode::SaveFile)?
            }
            Err(_) => self.status(t!("errors.save_failed_working_copy_preserved"))?,
        }
        Ok(())
    }

    fn allow_discard(&mut self) -> wasm::Result<bool> {
        if self.dirty && self.confirm_open != Some(self.revision) {
            self.confirm_open = Some(self.revision);
            self.status(t!("warnings.unsaved_new_or_open_again"))?;
            return Ok(false);
        }
        self.confirm_open = None;
        Ok(true)
    }

    fn show_page(&mut self) -> wasm::Result<()> {
        let mut bytes = [0; PAGE_BYTES];
        let mut page = Page { length: 0 };
        if let Some(working) = self.working.as_mut() {
            page = working
                .read_page(self.page_start, &mut bytes)
                .map_err(|_| -1)?;
        }
        let page_text = std::str::from_utf8(&bytes[..page.length]).map_err(|_| -1)?;
        self.original_page = page_text.to_owned();
        let text = CString::new(page_text).map_err(|_| -1)?;
        unsafe {
            textarea_set_text(self.text, text.as_ptr())?;
            let total_length = self.working.as_ref().map_or(0, WorkingCopy::length);
            let label = CString::new(format!(
                "{} / {}",
                self.page_start + page.length as u64,
                total_length
            ))
            .map_err(|_| -1)?;
            label_set_text(self.page_label, label.as_ptr().cast_mut())?;
        }
        self.page_length = page.length;
        Ok(())
    }

    fn status(&self, text: &str) -> wasm::Result<()> {
        let text = CString::new(text).map_err(|_| -1)?;
        unsafe { label_set_text(self.status, text.as_ptr().cast_mut()) }
    }
}
