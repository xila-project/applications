//! Settings screen: the server connection, the sign-in with a user name and a
//! password, the long-lived access token (typed in a field hidden until Show is
//! pressed, or imported from a file such as one on an SD card; a saved token
//! never shows again) and the entity list with a picker on the server. It edits
//! a draft of the configuration and writes the same files as the terminal route
//! when saved.

use embedded_i18n::t;
use home_assistant::{
    api,
    configuration::{
        Configuration, DEFAULT_REFRESH_SECONDS, Invalid, MAXIMUM_ENTITIES, is_valid_entity_id,
    },
    credential::{self, Input, Saved},
    error::Error,
    net::{Endpoint, device::Devices},
    picker::{self, Entry},
    sign_in::{Access, Flow, Step},
    storage::{MAXIMUM_TOKEN_LENGTH, Storage},
    text::{error_message, invalid_message},
};
use std::{path::Path, string::String, thread::sleep, time::Duration, vec::Vec};
use wasm::*;

use crate::widgets::*;

const ERROR_COLOR: u32 = 0xEF4444;
const SUCCESS_COLOR: u32 = 0x22C55E;
const MUTED_COLOR: u32 = 0x71717A;
/// Longest user name, password and code typed.
const MAXIMUM_CREDENTIAL_LENGTH: u32 = 128;

pub struct Context<'a> {
    pub storage: Option<&'a Storage>,
    pub access: &'a mut Access,
    /// Set when a close request is drained after a blocking call: the host
    /// sends it only once, so the run loop must see it.
    pub close_requested: &'a mut bool,
}

pub enum Outcome {
    Stay,
    Close,
    Saved(Box<Configuration>),
}

#[derive(Clone)]
enum Action {
    Save,
    Cancel,
    SignIn,
    ToggleToken,
    ReplaceToken,
    DeleteToken,
    Import,
    AddManual,
    OpenPicker,
    PickerBack,
    /// Shows the entities of the area at this index of the last areas answer.
    PickerArea(usize),
    PickerWithoutArea,
    RemoveEntity(usize),
    MoveUp(usize),
    MoveDown(usize),
}

/// The picker page over the settings.
struct Picker {
    root: ObjectHandle,
    /// The page body the list is built in.
    parent: ObjectHandle,
    content: ObjectHandle,
    /// The message line of the picker page: while the picker is open, the
    /// settings page is hidden, so messages go here.
    message: ObjectHandle,
    /// The last areas answer, when the area list shows.
    areas: Vec<Entry>,
    /// Switches of the entity rows showing, with the entity identifier.
    switches: Vec<(ObjectHandle, String)>,
}

pub struct Settings {
    window: ObjectHandle,
    root: ObjectHandle,
    draft: Configuration,
    message: ObjectHandle,
    url: ObjectHandle,
    refresh: ObjectHandle,
    /// The sign-in fields, hidden while a token is set.
    sign_in_section: ObjectHandle,
    sign_in_button: ObjectHandle,
    user: ObjectHandle,
    password: ObjectHandle,
    /// The field for the code of the second factor and its row, hidden until
    /// Home Assistant asks for the code.
    code_row: ObjectHandle,
    code: ObjectHandle,
    /// The sign-in that waits for the code.
    flow: Option<Flow>,
    /// The token of a sign-in on this screen and its server. Save stores it.
    signed_in: Option<(Endpoint, String)>,
    /// The token row and its hint, rebuilt when the saved token is replaced or
    /// deleted.
    token_section: ObjectHandle,
    token_content: ObjectHandle,
    /// The token field, or 0 while the row shows that a token is saved.
    token_field: ObjectHandle,
    token_toggle_label: ObjectHandle,
    token_visible: bool,
    /// Hint under the token field, shown while the field is hidden.
    token_hint: ObjectHandle,
    /// The saved token and the server of the saved configuration.
    saved_token: Option<String>,
    saved_endpoint: Option<Endpoint>,
    /// The token of the imported file. It never goes into the field.
    imported: Option<String>,
    /// The user asked to delete the saved token; Save does it.
    delete_token: bool,
    import_picker: Option<ObjectHandle>,
    import_pending: bool,
    entities_section: ObjectHandle,
    entities_content: ObjectHandle,
    manual_field: ObjectHandle,
    picker: Option<Picker>,
    actions: Vec<(ObjectHandle, Action)>,
}

/// Caption above a field.
unsafe fn caption(parent: ObjectHandle, text: &str) -> wasm::Result<ObjectHandle> {
    unsafe {
        let caption = paragraph(parent, text, FONT_SMALL)?;
        object_set_text_color(caption, MUTED_COLOR, 0)?;
        Ok(caption)
    }
}

unsafe fn section(parent: ObjectHandle, text: &str) -> wasm::Result<ObjectHandle> {
    unsafe { paragraph(parent, text, FONT_MEDIUM) }
}

/// A page filling the window: a bar, a message line, then a scrolling body.
struct Page {
    root: ObjectHandle,
    bar: ObjectHandle,
    message: ObjectHandle,
    body: ObjectHandle,
}

unsafe fn page(window: ObjectHandle, title: &str) -> wasm::Result<Page> {
    unsafe {
        let root = container(window)?;
        object_set_width(root, percentage(100)?)?;
        object_set_flex_grow(root, 1)?;
        object_set_flex_flow(root, FlexFlow::Column)?;
        let bar = flex(root, FlexFlow::Row)?;
        let heading = label(bar, title, FONT_LARGE)?;
        object_set_width(heading, 0)?;
        object_set_flex_grow(heading, 1)?;
        let message = paragraph(root, "", FONT_SMALL)?;
        set_hidden(message, true)?;
        let body = container(root)?;
        object_set_width(body, percentage(100)?)?;
        object_set_flex_grow(body, 1)?;
        object_set_flex_flow(body, FlexFlow::Column)?;
        object_set_flex_align(body, FlexAlign::Start, FlexAlign::Start, FlexAlign::Start)?;
        object_set_padding(body, 4)?;
        object_add_flag(body, ObjectFlag::Scrollable)?;
        Ok(Page {
            root,
            bar,
            message,
            body,
        })
    }
}

impl Settings {
    /// Opens the settings over the main screen, from `configuration` or empty
    /// fields when there is none. With a saved `token`, the screen only says
    /// that there is one, or shows the fields for another one with `replace`.
    pub unsafe fn open(
        window: ObjectHandle,
        configuration: Option<&Configuration>,
        token: Option<&str>,
        replace: bool,
    ) -> wasm::Result<Self> {
        let saved_endpoint =
            configuration.and_then(|configuration| Endpoint::parse(&configuration.url).ok());
        let draft = configuration.cloned().unwrap_or_else(|| Configuration {
            url: String::from("http://"),
            refresh_seconds: DEFAULT_REFRESH_SECONDS,
            entities: Vec::new(),
        });
        unsafe {
            let Page {
                root,
                bar,
                message,
                body,
            } = page(window, t!("settings.title"))?;
            let actions = vec![
                (button(bar, t!("settings.cancel"), OUTLINE)?, Action::Cancel),
                (button(bar, t!("settings.save"), PRIMARY)?, Action::Save),
            ];
            let root_page = root;
            let root = body;

            section(root, t!("settings.connection"))?;
            caption(root, t!("settings.url"))?;
            let url = field(root, &draft.url, 256)?;
            caption(root, t!("settings.refresh"))?;
            let refresh = field(root, &draft.refresh_seconds.to_string(), 6)?;

            let sign_in_section = flex(root, FlexFlow::Column)?;
            section(sign_in_section, t!("settings.sign_in"))?;
            caption(sign_in_section, t!("settings.user_name"))?;
            let user = field(sign_in_section, "", MAXIMUM_CREDENTIAL_LENGTH)?;
            caption(sign_in_section, t!("settings.password"))?;
            let password = field(sign_in_section, "", MAXIMUM_CREDENTIAL_LENGTH)?;
            textarea_set_password_mode(password, true)?;
            // The code shows above the button, but follows it in the order of
            // the focus: see `focus_code`.
            let form = flex(sign_in_section, FlexFlow::ColumnReverse)?;
            let sign_in_button = button(form, t!("settings.sign_in"), PRIMARY)?;
            let code_row = flex(form, FlexFlow::Column)?;
            caption(code_row, t!("settings.code"))?;
            let code = field(code_row, "", MAXIMUM_CREDENTIAL_LENGTH)?;
            set_hidden(code_row, true)?;
            caption(sign_in_section, t!("settings.password_help"))?;

            section(root, t!("settings.advanced"))?;
            caption(root, t!("settings.token"))?;
            let token_section = flex(root, FlexFlow::Column)?;
            let token_content = container(token_section)?;
            let import_row = flex(root, FlexFlow::Row)?;
            // It gets the focus after the sign-in, so it comes before the next
            // text field, which would open the keyboard.
            let import = button(import_row, t!("settings.import"), OUTLINE)?;
            paragraph(root, t!("settings.token_help_create"), FONT_SMALL)?;
            paragraph(root, t!("settings.token_help_terminal"), FONT_SMALL)?;

            section(root, t!("settings.entities"))?;
            let entities_section = flex(root, FlexFlow::Column)?;
            let entities_content = container(entities_section)?;
            caption(root, t!("settings.entity_id"))?;
            let manual_field = field(root, "", 64)?;

            let mut settings = Self {
                window,
                root: root_page,
                draft,
                message,
                url,
                refresh,
                sign_in_section,
                sign_in_button,
                user,
                password,
                code_row,
                code,
                flow: None,
                signed_in: None,
                token_section,
                token_content,
                token_field: 0,
                token_toggle_label: 0,
                token_visible: false,
                token_hint: 0,
                saved_token: token.map(String::from),
                saved_endpoint,
                imported: None,
                delete_token: false,
                import_picker: None,
                import_pending: false,
                entities_section,
                entities_content,
                manual_field,
                picker: None,
                actions,
            };
            settings.actions.push((sign_in_button, Action::SignIn));
            settings.actions.push((import, Action::Import));
            settings.build_token(replace)?;
            settings.build_entities()?;
            Ok(settings)
        }
    }

    pub unsafe fn close(self) -> wasm::Result<()> {
        unsafe {
            let length = secret_text(self.password)?.len();
            clear_secret(self.password, length, MAXIMUM_CREDENTIAL_LENGTH)?;
            if let Some(picker) = &self.picker {
                delete(picker.root)?;
            }
            delete(self.root)
        }
    }

    /// Token row: "Token set" with the replace and delete actions, or an empty
    /// field. The field starts visible, so the token can be typed directly;
    /// Show and Hide only act on the text typed here.
    unsafe fn build_token(&mut self, replace: bool) -> wasm::Result<()> {
        unsafe {
            delete(self.token_content)?;
            self.actions.retain(|(_, action)| {
                !matches!(
                    action,
                    Action::ToggleToken | Action::ReplaceToken | Action::DeleteToken
                )
            });
            let content = flex(self.token_section, FlexFlow::Column)?;
            self.token_content = content;
            let row = flex(content, FlexFlow::Row)?;
            let known = self.saved_token.is_some() || self.signed_in.is_some();
            let set = known && !self.delete_token && !replace;
            // LVGL moves the focus only from the object that hides, not from
            // its children: the button hides first.
            set_hidden(self.sign_in_button, set)?;
            set_hidden(self.sign_in_section, set)?;
            if set {
                let text = label(row, t!("settings.token_set"), FONT_MEDIUM)?;
                object_set_width(text, 0)?;
                object_set_flex_grow(text, 1)?;
                self.actions.push((
                    button(row, t!("settings.replace"), OUTLINE)?,
                    Action::ReplaceToken,
                ));
                self.actions.push((
                    button(row, t!("settings.delete"), DESTRUCTIVE)?,
                    Action::DeleteToken,
                ));
                self.token_field = 0;
                self.token_toggle_label = 0;
                self.token_hint = 0;
            } else {
                self.build_token_field(row)?;
                if self.delete_token {
                    caption(content, t!("settings.token_deleted_on_save"))?;
                }
            }
        }
        Ok(())
    }

    unsafe fn build_token_field(&mut self, row: ObjectHandle) -> wasm::Result<()> {
        unsafe {
            let token_field = field(row, "", MAXIMUM_TOKEN_LENGTH as u32)?;
            object_set_width(token_field, 0)?;
            object_set_flex_grow(token_field, 1)?;
            let (toggle, toggle_label) = labelled_button(row, t!("settings.hide"), OUTLINE)?;
            self.token_field = token_field;
            self.token_toggle_label = toggle_label;
            self.token_visible = true;
            self.token_hint = caption(self.token_content, t!("settings.token_hint"))?;
            set_hidden(self.token_hint, true)?;
            self.actions.push((toggle, Action::ToggleToken));
        }
        Ok(())
    }

    /// Entity list: one row per entity with reorder and remove actions, then
    /// the add buttons.
    unsafe fn build_entities(&mut self) -> wasm::Result<()> {
        unsafe {
            delete(self.entities_content)?;
            self.actions.retain(|(_, action)| {
                !matches!(
                    action,
                    Action::AddManual
                        | Action::OpenPicker
                        | Action::RemoveEntity(_)
                        | Action::MoveUp(_)
                        | Action::MoveDown(_)
                )
            });
            self.entities_content = flex(self.entities_section, FlexFlow::Column)?;
            let section = self.entities_content;
            for index in 0..self.draft.entities.len() {
                let row = flex(section, FlexFlow::Row)?;
                let name = label(row, &self.draft.entities[index], FONT_MEDIUM)?;
                object_set_width(name, 0)?;
                object_set_flex_grow(name, 1)?;
                if index > 0 {
                    self.actions.push((
                        button(row, t!("settings.up"), OUTLINE)?,
                        Action::MoveUp(index),
                    ));
                }
                if index + 1 < self.draft.entities.len() {
                    self.actions.push((
                        button(row, t!("settings.down"), OUTLINE)?,
                        Action::MoveDown(index),
                    ));
                }
                self.actions.push((
                    button(row, t!("settings.remove"), DESTRUCTIVE)?,
                    Action::RemoveEntity(index),
                ));
            }
            if self.draft.entities.len() < MAXIMUM_ENTITIES {
                let buttons = flex(section, FlexFlow::Row)?;
                self.actions.push((
                    button(buttons, t!("settings.add_manual"), OUTLINE)?,
                    Action::AddManual,
                ));
                self.actions.push((
                    button(buttons, t!("settings.add_from_server"), OUTLINE)?,
                    Action::OpenPicker,
                ));
            }
        }
        Ok(())
    }

    unsafe fn show_message(&self, text: &str, color: u32) -> wasm::Result<()> {
        // While the picker is open, its page covers the settings: the message
        // goes to the picker page, not to the hidden settings one.
        let message = match &self.picker {
            Some(picker) => picker.message,
            None => self.message,
        };
        unsafe {
            set_text(message, text)?;
            object_set_text_color(message, color, 0)?;
            set_hidden(message, text.is_empty())?;
        }
        Ok(())
    }

    /// Shows an error. When another token is necessary, it also shows the
    /// fields for it.
    unsafe fn show_error(&mut self, error: &Error) -> wasm::Result<()> {
        let needs_token = matches!(
            error,
            Error::TokenForNewServer | Error::Unauthorized | Error::SignInEnded
        );
        unsafe {
            if needs_token && self.token_field == 0 {
                self.build_token(true)?;
            }
            self.show_message(&error_message(error), ERROR_COLOR)
        }
    }

    /// Reads the connection fields into the draft.
    unsafe fn read_fields(&mut self) -> wasm::Result<core::result::Result<(), Invalid>> {
        unsafe {
            self.draft.url = field_text(self.url)?.trim().into();
            match field_text(self.refresh)?.trim().parse::<u32>() {
                Ok(seconds) => self.draft.refresh_seconds = seconds,
                Err(_) => return Ok(Err(Invalid::Refresh)),
            }
        }
        Ok(Ok(()))
    }

    /// The endpoint of the draft URL, or the validation message.
    unsafe fn endpoint(&mut self) -> wasm::Result<core::result::Result<Endpoint, String>> {
        if let Err(invalid) = unsafe { self.read_fields()? } {
            return Ok(Err(String::from(invalid_message(invalid))));
        }
        match Endpoint::parse(&self.draft.url) {
            Ok(endpoint) => Ok(Ok(endpoint)),
            Err(error) => Ok(Err(error_message(&error))),
        }
    }

    unsafe fn typed_token(&self) -> wasm::Result<String> {
        if self.token_field == 0 {
            return Ok(String::new());
        }
        unsafe { field_text(self.token_field) }
    }

    /// The token of a request to `endpoint`: the picker and the save both need
    /// one that the header can carry and that may go to this server.
    unsafe fn token(
        &mut self,
        endpoint: &Endpoint,
    ) -> wasm::Result<core::result::Result<String, Error>> {
        let typed = unsafe { self.typed_token()? };
        let input = match &self.imported {
            Some(token) if typed.trim().is_empty() => Input::Imported(token),
            _ => Input::Typed(&typed),
        };
        let saved = match &self.signed_in {
            Some((endpoint, token)) => Some(Saved {
                token,
                endpoint: Some(endpoint),
            }),
            None => self.saved_token.as_deref().map(|token| Saved {
                token,
                endpoint: self.saved_endpoint.as_ref(),
            }),
        }
        .filter(|_| !self.delete_token);
        Ok(credential::select(input, saved, endpoint).map(String::from))
    }

    /// Shows a message and lets the display catch up before a blocking call.
    unsafe fn busy(&self, text: &str) -> wasm::Result<()> {
        unsafe { self.show_message(text, MUTED_COLOR)? };
        sleep(Duration::from_millis(30));
        Ok(())
    }

    /// Discards the window events queued while a blocking call ran, so a tap
    /// made during it does not start another one right away. The close
    /// request is the exception: the host sends it only once, so it is kept
    /// for the run loop. Drain before showing the result to keep input
    /// for the updated controls.
    unsafe fn drain_events(&mut self, context: &mut Context<'_>) -> wasm::Result<()> {
        loop {
            let Some(EventRecord { kind: code, .. }) = next_window_event(self.window)? else {
                return Ok(());
            };
            if code == EVENT_CLOSE_REQUESTED {
                *context.close_requested = true;
                return Ok(());
            }
        }
    }

    /// Whether a sign-in is not complete: the user typed a password or a code,
    /// or the server waits for the code and the user gave no token instead.
    unsafe fn is_signing_in(&self) -> wasm::Result<bool> {
        unsafe {
            Ok(!secret_text(self.password)?.is_empty()
                || (self.flow.is_some()
                    && (!secret_text(self.code)?.is_empty()
                        || (self.imported.is_none() && self.typed_token()?.trim().is_empty()))))
        }
    }

    /// Moves the focus from the button of the sign-in to the field for the
    /// code. A guest cannot set the focus, but LVGL moves it from an object
    /// that hides to the next one.
    unsafe fn focus_code(&self) -> wasm::Result<()> {
        unsafe {
            set_hidden(self.sign_in_button, true)?;
            set_hidden(self.sign_in_button, false)
        }
    }

    /// Signs in with the typed password, or goes on with the typed code.
    /// Returns whether the device now has a token.
    unsafe fn sign_in(&mut self, context: &mut Context<'_>) -> wasm::Result<bool> {
        unsafe {
            let endpoint = match self.endpoint()? {
                Ok(endpoint) => endpoint,
                Err(message) => {
                    self.show_message(&message, ERROR_COLOR)?;
                    return Ok(false);
                }
            };
            // The code goes only to the server that asked for it.
            if let Some(flow) = &self.flow
                && flow.endpoint != endpoint
            {
                self.flow = None;
                set_hidden(self.code_row, true)?;
            }
            let user = field_text(self.user)?;
            let password = secret_text(self.password)?;
            let code = secret_text(self.code)?;
            // A new password starts again.
            let resumes = self.flow.is_some() && password.is_empty();
            // An empty field makes no request: Home Assistant would count it as
            // a failed sign-in.
            if resumes && code.trim().is_empty() {
                self.show_message(t!("settings.code_needed"), MUTED_COLOR)?;
                return Ok(false);
            }
            if !resumes && (user.trim().is_empty() || password.is_empty()) {
                self.show_error(&Error::WrongPassword)?;
                return Ok(false);
            }
            clear_secret(self.password, password.len(), MAXIMUM_CREDENTIAL_LENGTH)?;
            clear_secret(self.code, code.len(), MAXIMUM_CREDENTIAL_LENGTH)?;
            self.busy(t!("settings.loading"))?;
            let flow = match self.flow.take().filter(|_| resumes) {
                Some(flow) => Ok(flow),
                None => Flow::start(&mut Devices, &endpoint),
            };
            let credentials = [("username", user.trim()), ("password", password.as_str())];
            let code_field = [("code", code.trim())];
            let fields: &[_] = if resumes { &code_field } else { &credentials };
            let result = match &flow {
                Ok(flow) => flow.send(&mut Devices, context.access, fields),
                Err(error) => Err(error.clone()),
            };
            drop((password, code));
            self.drain_events(context)?;
            let code_needed = matches!(result, Ok(Step::Code) | Err(Error::WrongCode));
            self.flow = flow.ok().filter(|_| code_needed);
            set_hidden(self.code_row, !code_needed)?;
            if code_needed {
                self.focus_code()?;
            }
            match result {
                Ok(Step::Token(token)) => {
                    self.signed_in = Some((endpoint, token));
                    self.imported = None;
                    self.delete_token = false;
                    self.build_token(false)?;
                    self.show_message(t!("settings.signed_in"), SUCCESS_COLOR)?;
                    return Ok(true);
                }
                Ok(Step::Code) => self.show_message(t!("settings.code_needed"), MUTED_COLOR)?,
                Err(error) => self.show_error(&error)?,
            }
            Ok(false)
        }
    }

    unsafe fn choose_import_file(&mut self) -> wasm::Result<()> {
        let mode = FilePickerMode::OpenFile as u32;
        let initial = if Path::new("/media/sd_card").is_dir() {
            c"/media/sd_card/home_assistant_token.txt"
        } else {
            c"/"
        };
        unsafe {
            if let Some(picker) = self.import_picker {
                file_picker_reset(picker, mode, initial.as_ptr())?;
            } else {
                self.import_picker = Some(file_picker_create(self.root, mode, initial.as_ptr())?);
            }
        }
        self.import_pending = true;
        Ok(())
    }

    pub fn is_importing(&self) -> bool {
        self.import_pending
    }

    pub unsafe fn poll_import(&mut self, context: &mut Context<'_>) -> wasm::Result<()> {
        let Some(picker) = self.import_picker.filter(|_| self.import_pending) else {
            return Ok(());
        };
        let status = unsafe { file_picker_get_status(picker)? };
        if status == FilePickerStatus::Pending as u32 {
            return Ok(());
        }
        self.import_pending = false;
        if status != FilePickerStatus::Selected as u32 {
            return Ok(());
        }
        let mut buffer = Vec::new();
        let path = read_graphics_string(&mut buffer, |output, capacity, required| unsafe {
            file_picker_get_path(picker, output, capacity, required)
        })?
        .to_str()
        .map_err(|_| -1)?;
        let result = Storage::read_token_file(path);
        unsafe { self.drain_events(context)? };
        match result {
            Ok(token) => {
                self.imported = Some(token);
                unsafe {
                    if self.token_field != 0 {
                        set_field_bounded(self.token_field, "", MAXIMUM_TOKEN_LENGTH as u32)?;
                    }
                    self.show_message(t!("settings.imported"), SUCCESS_COLOR)
                }
            }
            Err(error) => unsafe { self.show_error(&error) },
        }
    }

    /// Opens the picker page and loads the areas of the server.
    unsafe fn open_picker(&mut self, context: &mut Context<'_>) -> wasm::Result<()> {
        let endpoint = match unsafe { self.endpoint()? } {
            Ok(endpoint) => endpoint,
            Err(message) => return unsafe { self.show_message(&message, ERROR_COLOR) },
        };
        let token = match unsafe { self.token(&endpoint)? } {
            Ok(token) => token,
            Err(error) => return unsafe { self.show_error(&error) },
        };
        unsafe {
            set_hidden(self.root, true)?;
            sleep(Duration::from_millis(30));
            let Page {
                root: picker_root,
                bar,
                message: picker_message,
                body: parent,
            } = page(self.window, t!("settings.picker_title"))?;
            self.actions.push((
                button(bar, t!("settings.back"), OUTLINE)?,
                Action::PickerBack,
            ));
            let content = flex(parent, FlexFlow::Column)?;
            paragraph(content, t!("settings.loading"), FONT_SMALL)?;
            self.picker = Some(Picker {
                root: picker_root,
                parent,
                content,
                message: picker_message,
                areas: Vec::new(),
                switches: Vec::new(),
            });
            self.busy(t!("settings.loading"))?;
            let answer = context
                .access
                .bearer(&mut Devices, &endpoint, &token)
                .and_then(|token| {
                    api::render_template(&mut Devices, &endpoint, token, &picker::areas_template())
                });
            self.drain_events(context)?;
            match answer {
                Ok(text) => {
                    let answer = picker::parse_entries(&text, false);
                    if let Some(picker) = &mut self.picker {
                        picker.areas = answer.entries;
                    }
                    self.build_picker_areas(answer.truncated)?;
                    // The list replaced the loading line.
                    self.show_message("", MUTED_COLOR)
                }
                Err(error) => {
                    self.close_picker_page()?;
                    self.show_error(&error)
                }
            }
        }
    }

    /// The area list of the picker.
    unsafe fn build_picker_areas(&mut self, truncated: bool) -> wasm::Result<()> {
        unsafe {
            let areas = match &self.picker {
                Some(picker) => picker.areas.clone(),
                None => return Ok(()),
            };
            self.actions.retain(|(_, action)| {
                !matches!(action, Action::PickerArea(_) | Action::PickerWithoutArea)
            });
            if let Some(picker) = &mut self.picker {
                delete(picker.content)?;
                picker.switches.clear();
                picker.content = flex(picker.parent, FlexFlow::Column)?;
                let content = picker.content;
                if areas.is_empty() {
                    paragraph(content, t!("settings.no_areas"), FONT_SMALL)?;
                }
                if truncated {
                    paragraph(content, t!("settings.list_truncated"), FONT_SMALL)?;
                }
                for (index, area) in areas.iter().enumerate() {
                    let caption = if area.name.is_empty() {
                        area.identifier.clone()
                    } else {
                        std::format!("{} ({})", area.name, area.identifier)
                    };
                    self.actions.push((
                        button(content, &caption, OUTLINE)?,
                        Action::PickerArea(index),
                    ));
                }
                self.actions.push((
                    button(content, t!("settings.without_area"), OUTLINE)?,
                    Action::PickerWithoutArea,
                ));
            }
        }
        Ok(())
    }

    /// The entities of one area, or of no area, as switch rows.
    unsafe fn build_picker_entities(
        &mut self,
        template: &str,
        context: &mut Context<'_>,
    ) -> wasm::Result<()> {
        let endpoint = match unsafe { self.endpoint()? } {
            Ok(endpoint) => endpoint,
            Err(message) => return unsafe { self.show_message(&message, ERROR_COLOR) },
        };
        let token = match unsafe { self.token(&endpoint)? } {
            Ok(token) => token,
            Err(error) => return unsafe { self.show_error(&error) },
        };
        unsafe { self.busy(t!("settings.loading"))? };
        let answer = context
            .access
            .bearer(&mut Devices, &endpoint, &token)
            .and_then(|token| api::render_template(&mut Devices, &endpoint, token, template));
        unsafe { self.drain_events(context)? };
        let answer = match answer {
            Ok(text) => picker::parse_entries(&text, true),
            Err(error) => return unsafe { self.show_error(&error) },
        };
        unsafe {
            self.actions.retain(|(_, action)| {
                !matches!(action, Action::PickerArea(_) | Action::PickerWithoutArea)
            });
            let Some(picker) = &mut self.picker else {
                return Ok(());
            };
            delete(picker.content)?;
            picker.switches.clear();
            picker.content = flex(picker.parent, FlexFlow::Column)?;
            let content = picker.content;
            if answer.entries.is_empty() {
                paragraph(content, t!("settings.no_entities_in_area"), FONT_SMALL)?;
            }
            if answer.truncated {
                paragraph(content, t!("settings.list_truncated"), FONT_SMALL)?;
            }
            for entry in &answer.entries {
                let row = flex(content, FlexFlow::Row)?;
                let caption = if entry.name.is_empty() {
                    entry.identifier.clone()
                } else {
                    std::format!("{} ({})", entry.name, entry.identifier)
                };
                let name = label(row, &caption, FONT_MEDIUM)?;
                object_set_width(name, 0)?;
                object_set_flex_grow(name, 1)?;
                let switch = switch_create(row)?;
                let checked = self.draft.entities.contains(&entry.identifier);
                set_checked(switch, checked)?;
                picker.switches.push((switch, entry.identifier.clone()));
            }
            // The list replaced the loading line.
            self.show_message("", MUTED_COLOR)?;
        }
        Ok(())
    }

    unsafe fn close_picker_page(&mut self) -> wasm::Result<()> {
        if let Some(picker) = self.picker.take() {
            self.actions.retain(|(_, action)| {
                !matches!(
                    action,
                    Action::PickerBack | Action::PickerArea(_) | Action::PickerWithoutArea
                )
            });
            unsafe {
                delete(picker.root)?;
                set_hidden(self.root, false)?;
            }
        }
        Ok(())
    }

    /// Adds or removes an entity of the picker in the draft; returns whether
    /// the draft changed. Adding past the entity limit changes nothing.
    fn toggle_picker_entity(&mut self, identifier: &str, checked: bool) -> bool {
        if checked {
            if self.draft.entities.len() >= MAXIMUM_ENTITIES {
                return false;
            }
            if !self
                .draft
                .entities
                .iter()
                .any(|entity| entity == identifier)
            {
                self.draft.entities.push(String::from(identifier));
                return true;
            }
        } else {
            self.draft.entities.retain(|entity| entity != identifier);
        }
        true
    }

    /// Saves the draft: the configuration file and the token file, each
    /// written atomically.
    unsafe fn save(&mut self, context: &mut Context<'_>) -> wasm::Result<Outcome> {
        unsafe {
            if let Err(invalid) = self.read_fields()?.and_then(|()| self.draft.validate()) {
                self.show_message(invalid_message(invalid), ERROR_COLOR)?;
                return Ok(Outcome::Stay);
            }
            let Some(storage) = context.storage else {
                self.show_error(&Error::Storage)?;
                return Ok(Outcome::Stay);
            };
            let endpoint = match Endpoint::parse(&self.draft.url) {
                Ok(endpoint) => endpoint,
                Err(error) => {
                    self.show_error(&error)?;
                    return Ok(Outcome::Stay);
                }
            };
            // A deleted token needs no replacement.
            let token = match self.token(&endpoint)? {
                Ok(token) => Some(token),
                Err(Error::MissingToken) if self.delete_token => None,
                Err(error) => {
                    self.show_error(&error)?;
                    return Ok(Outcome::Stay);
                }
            };
            // The token is written first: a failed write then cannot leave the
            // old token beside the address of a new server.
            let written = match &token {
                Some(token) => storage.save_token(token),
                None => storage.remove_token(),
            };
            if let Err(error) = written.and_then(|()| storage.save(&self.draft)) {
                self.show_error(&error)?;
                return Ok(Outcome::Stay);
            }
        }
        Ok(Outcome::Saved(Box::new(self.draft.clone())))
    }

    /// Handles one event; returns what the settings do next.
    pub unsafe fn handle(
        &mut self,
        code: u32,
        target: ObjectHandle,
        context: &mut Context<'_>,
    ) -> wasm::Result<Outcome> {
        if self.import_pending {
            return Ok(Outcome::Stay);
        }
        unsafe {
            if code == EventCode::ValueChanged as u32 {
                if let Some(picker) = &self.picker
                    && let Some((_, identifier)) =
                        picker.switches.iter().find(|(switch, _)| *switch == target)
                {
                    let identifier = identifier.clone();
                    let checked = is_checked(target)?;
                    if checked && !self.toggle_picker_entity(&identifier, checked) {
                        // The draft did not change: the switch goes back off.
                        set_checked(target, false)?;
                        let text = t!(
                            "settings.too_many_entities",
                            count = MAXIMUM_ENTITIES as u64
                        )
                        .to_string();
                        self.show_message(&text, ERROR_COLOR)?;
                    }
                }
                return Ok(Outcome::Stay);
            }
            if code != EventCode::Clicked as u32 {
                return Ok(Outcome::Stay);
            }
            let Some(action) = self
                .actions
                .iter()
                .find(|(object, _)| *object == target)
                .map(|(_, action)| action.clone())
            else {
                return Ok(Outcome::Stay);
            };
            // The user can save, or open the picker, right after the password.
            if matches!(action, Action::Save | Action::OpenPicker)
                && self.is_signing_in()?
                && (!self.sign_in(context)? || *context.close_requested)
            {
                return Ok(Outcome::Stay);
            }
            match action {
                Action::Save => return self.save(context),
                Action::Cancel => return Ok(Outcome::Close),
                Action::SignIn => {
                    self.sign_in(context)?;
                }
                Action::ToggleToken => {
                    self.token_visible = !self.token_visible;
                    let caption = if self.token_visible {
                        t!("settings.hide")
                    } else {
                        t!("settings.show")
                    };
                    set_text(self.token_toggle_label, caption)?;
                    textarea_set_password_mode(self.token_field, !self.token_visible)?;
                    set_hidden(self.token_hint, self.token_visible)?;
                }
                // The saved token stays in use until the user gives another one.
                Action::ReplaceToken => self.build_token(true)?,
                Action::DeleteToken => {
                    self.delete_token = true;
                    self.imported = None;
                    self.signed_in = None;
                    self.build_token(false)?;
                }
                Action::Import => self.choose_import_file()?,
                Action::AddManual => {
                    let text = field_text(self.manual_field)?.trim().to_string();
                    if is_valid_entity_id(&text)
                        && !self.draft.entities.iter().any(|entity| entity == &text)
                        && self.draft.entities.len() < MAXIMUM_ENTITIES
                    {
                        self.draft.entities.push(text);
                        set_field_bounded(self.manual_field, "", 64)?;
                        self.build_entities()?;
                    } else {
                        self.show_message(invalid_message(Invalid::Entity), ERROR_COLOR)?;
                    }
                }
                Action::OpenPicker => self.open_picker(context)?,
                Action::PickerBack => {
                    self.close_picker_page()?;
                    self.build_entities()?;
                }
                Action::PickerArea(index) => {
                    let area = self
                        .picker
                        .as_ref()
                        .and_then(|picker| picker.areas.get(index))
                        .map(|area| area.identifier.clone());
                    if let Some(area) = area {
                        let template = picker::area_entities_template(&area).map_err(|_| -1)?;
                        self.build_picker_entities(&template, context)?;
                    }
                }
                Action::PickerWithoutArea => {
                    let template = picker::no_area_entities_template();
                    self.build_picker_entities(&template, context)?;
                }
                Action::RemoveEntity(index) => {
                    if index < self.draft.entities.len() {
                        self.draft.entities.remove(index);
                    }
                    self.build_entities()?;
                }
                Action::MoveUp(index) => {
                    if index > 0 && index < self.draft.entities.len() {
                        self.draft.entities.swap(index - 1, index);
                    }
                    self.build_entities()?;
                }
                Action::MoveDown(index) => {
                    if index + 1 < self.draft.entities.len() {
                        self.draft.entities.swap(index, index + 1);
                    }
                    self.build_entities()?;
                }
            }
        }
        Ok(Outcome::Stay)
    }
}
