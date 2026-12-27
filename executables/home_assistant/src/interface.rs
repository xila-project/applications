//! Main screen: a bar with the time since the last refresh and the refresh
//! and settings buttons, the errors, then a grid of entity cards. Each card
//! shows one configured entity and the controls its domain has. The settings
//! screen opens over it, automatically when the configuration or the token
//! is missing.

use std::{
    thread::sleep,
    time::{Duration, Instant},
};

use embedded_i18n::t;
use home_assistant::{
    api,
    climate::rounded,
    configuration::{self, Configuration, Invalid, domain_of},
    error::Error,
    net::{Endpoint, device::Devices},
    service,
    sign_in::Access,
    state::{Control, Domain, EntityState, controls},
    storage::Storage,
    text::{age, error_message, invalid_message},
};
use wasm::*;

use crate::settings::{Context, Outcome, Settings};
use crate::widgets::*;

include!(concat!(env!("OUT_DIR"), "/shortcut_icon.rs"));

/// Windows narrower than this show two cards per row instead of three.
const WIDE_MINIMUM_WIDTH: i32 = 400;
const ERROR_COLOR: u32 = 0xEF4444;
const MUTED_COLOR: u32 = 0x71717A;
/// A new thermostat target is sent when no tap changed it for this long.
const SEND_PAUSE: Duration = Duration::from_millis(800);

/// A card button and the control it calls.
struct CardButton {
    object: ObjectHandle,
    caption: ObjectHandle,
    control: Control,
}

/// One entity card.
struct Card {
    name: ObjectHandle,
    media: ObjectHandle,
    value: ObjectHandle,
    error: ObjectHandle,
    buttons: Vec<CardButton>,
    /// The target temperature between the two buttons of a thermostat.
    target: ObjectHandle,
    /// The target that the user chose and that is not sent yet.
    pending: Option<f32>,
}

pub struct Interface {
    window: ObjectHandle,
    columns: i32,
    storage: Option<Storage>,
    configuration: Option<Configuration>,
    /// The parsed configuration that failed validation, kept as the draft of
    /// the settings when they open at start.
    setup_draft: Option<Configuration>,
    /// The token of the token file.
    token: Option<String>,
    access: Access,
    header: ObjectHandle,
    status: ObjectHandle,
    refresh_button: ObjectHandle,
    settings_button: ObjectHandle,
    notice: ObjectHandle,
    grid: ObjectHandle,
    cards: Vec<Card>,
    entities: Vec<String>,
    states: Vec<Option<EntityState>>,
    errors: Vec<Option<Error>>,
    last_refresh: Option<Instant>,
    next_refresh: Option<Instant>,
    /// Error of the last refresh.
    error: Option<Error>,
    /// Error of the last service call. It stays visible across the refresh
    /// that follows the call, and clears on the next successful refresh.
    action_error: Option<Error>,
    /// When to send the pending targets.
    send_due: Option<Instant>,
    /// Set when a close request arrived, including one drained after a
    /// refresh: the host sends it only once, so it must not be lost.
    close_requested: bool,
    /// Problem found while reading the files at start.
    startup_error: Option<Error>,
    /// Which configuration field failed validation at start.
    startup_invalid: Option<Invalid>,
    shown_status: String,
    settings: Option<Settings>,
}

impl Interface {
    pub fn new() -> wasm::Result<Self> {
        unsafe {
            require_graphics(GUEST_MINIMUM_MINOR, FEATURE_GRAPHICS | FEATURE_FILE_BROWSER)?;
            let window = window_create()?;
            window_set_icon(window, ICON_TEXT.as_ptr(), ICON_COLOR)?;
            let _ = window_set_caption(window, APPLICATION_NAME.as_ptr(), 0);
            object_set_flex_flow(window, FlexFlow::Column)?;
            object_remove_flag(window, ObjectFlag::Scrollable)?;
            object_update_layout(window)?;
            let columns = if object_get_width(window)? < WIDE_MINIMUM_WIDTH {
                2
            } else {
                3
            };
            object_set_padding(window, 4)?;

            let header = layout::bar(window)?;
            let status = label(header, "", FONT_SMALL)?;
            object_set_width(status, 0)?;
            object_set_flex_grow(status, 1)?;
            object_set_text_color(status, MUTED_COLOR, 0)?;
            let refresh_button = button(header, SYMBOL_REFRESH, OUTLINE)?;
            let settings_button = button(header, SYMBOL_SETTINGS, OUTLINE)?;
            for action in [refresh_button, settings_button] {
                object_set_size(action, layout::ACTION, layout::ACTION)?;
                object_set_padding(action, 0)?;
            }

            let notice = paragraph(window, "", FONT_SMALL)?;
            object_set_text_color(notice, ERROR_COLOR, 0)?;
            set_hidden(notice, true)?;

            let grid = Self::create_grid(window)?;

            Ok(Self {
                window,
                columns,
                storage: Storage::from_environment(),
                configuration: None,
                setup_draft: None,
                token: None,
                access: Access::default(),
                header,
                status,
                refresh_button,
                settings_button,
                notice,
                grid,
                cards: Vec::new(),
                entities: Vec::new(),
                states: Vec::new(),
                errors: Vec::new(),
                last_refresh: None,
                next_refresh: None,
                error: None,
                action_error: None,
                send_due: None,
                close_requested: false,
                startup_error: None,
                startup_invalid: None,
                shown_status: String::new(),
                settings: None,
            })
        }
    }

    unsafe fn create_grid(window: ObjectHandle) -> wasm::Result<ObjectHandle> {
        unsafe {
            let grid = container(window)?;
            object_set_width(grid, percentage(100)?)?;
            object_set_flex_grow(grid, 1)?;
            object_set_flex_flow(grid, FlexFlow::Column)?;
            object_set_flex_align(grid, FlexAlign::Start, FlexAlign::Start, FlexAlign::Start)?;
            object_add_flag(grid, ObjectFlag::Scrollable)?;
            Ok(grid)
        }
    }

    /// Reads the files, builds the cards and shows the first states; opens the
    /// settings when the configuration or the token is missing.
    fn start(&mut self) -> wasm::Result<()> {
        match &self.storage {
            None => self.startup_error = Some(Error::Storage),
            Some(storage) => {
                match storage.load() {
                    Ok(configuration) => self.configuration = configuration,
                    Err(error) => self.startup_error = Some(error),
                }
                match storage.token() {
                    Ok(token) => self.token = token,
                    // A configuration error shows first when both fail.
                    Err(error) if self.startup_error.is_none() => self.startup_error = Some(error),
                    Err(_) => (),
                }
            }
        }
        if let Some(configuration) = &self.configuration
            && let Err(invalid) = configuration.validate()
        {
            self.startup_invalid = Some(invalid);
            self.setup_draft = Some(configuration.clone());
            self.configuration = None;
        }
        self.show_notice()?;
        // The settings open by themselves when the configuration or the
        // token is missing, even though the missing token is also a start
        // error: it shows once, in the settings. The cards are built anyway,
        // so the main screen is usable after Cancel.
        let needs_setup = self.configuration.is_none() || self.token.is_none();
        if needs_setup {
            if self.configuration.is_some() {
                self.rebuild()?;
            }
            return self.open_settings();
        }
        if self.configuration.is_none() {
            return Ok(());
        }
        self.rebuild()?;
        self.refresh()
    }

    fn open_settings(&mut self) -> wasm::Result<()> {
        self.send_targets()?;
        let draft = self.configuration.as_ref().or(self.setup_draft.as_ref());
        let token = self.token.as_deref();
        // The settings ask for a new token when the server refused this one. A
        // blocked address does not make the token bad.
        let refusal = self.refusal();
        let replace = refusal.is_some_and(|error| *error != Error::SignInBlocked);
        let settings = unsafe { Settings::open(self.window, draft, token, replace)? };
        // The settings fill the window: the header, the notice and the card
        // grid hide while they are open.
        unsafe {
            set_hidden(self.header, true)?;
            set_hidden(self.notice, true)?;
            set_hidden(self.grid, true)?;
        }
        self.settings = Some(settings);
        Ok(())
    }

    fn close_settings(&mut self) -> wasm::Result<()> {
        if let Some(settings) = self.settings.take() {
            unsafe {
                settings.close()?;
                set_hidden(self.header, false)?;
                set_hidden(self.notice, false)?;
                set_hidden(self.grid, false)?;
            }
        }
        Ok(())
    }

    /// Applies a configuration saved by the settings, and reloads the token
    /// file written with it.
    fn apply_saved(&mut self, configuration: Configuration) -> wasm::Result<()> {
        if let Some(storage) = &self.storage {
            match storage.token() {
                Ok(token) => {
                    self.token = token;
                    self.startup_error = None;
                }
                Err(error) => self.startup_error = Some(error),
            }
        }
        self.configuration = Some(configuration);
        self.setup_draft = None;
        self.startup_invalid = None;
        self.error = None;
        self.action_error = None;
        self.last_refresh = None;
        self.rebuild()?;
        self.show_notice()?;
        self.refresh()
    }

    /// Shows `text` in the status line right away, before a blocking call.
    fn show_busy(&mut self, text: &str) -> wasm::Result<()> {
        unsafe {
            set_text(self.status, text)?;
            object_set_text_color(self.status, MUTED_COLOR, 0)?;
        }
        self.shown_status = String::from(text);
        // Let the display catch up before the guest blocks on the network.
        sleep(Duration::from_millis(30));
        Ok(())
    }

    /// Recreates the cards from the configuration.
    fn rebuild(&mut self) -> wasm::Result<()> {
        unsafe {
            delete(self.grid)?;
            self.grid = Self::create_grid(self.window)?;
        }
        self.cards.clear();
        self.send_due = None;
        self.entities = self
            .configuration
            .as_ref()
            .map(|configuration| configuration.entities.clone())
            .unwrap_or_default();
        self.states = self.entities.iter().map(|_| None).collect();
        self.errors = self.entities.iter().map(|_| None).collect();
        let mut grid = layout::CardGrid::new(self.grid, self.columns);
        for index in 0..self.entities.len() {
            let card = unsafe { self.create_card(index, &mut grid)? };
            self.cards.push(card);
        }
        self.show_notice()
    }

    unsafe fn create_card(&self, index: usize, grid: &mut layout::CardGrid) -> wasm::Result<Card> {
        let entity_id = &self.entities[index];
        let domain = Domain::parse(entity_id);
        unsafe {
            let player = domain == Domain::MediaPlayer;
            let card = grid.card(
                if player { self.columns } else { 1 },
                if player || domain == Domain::Climate {
                    112
                } else {
                    84
                },
            )?;
            object_set_flex_align(
                card,
                FlexAlign::SpaceBetween,
                FlexAlign::Start,
                FlexAlign::Start,
            )?;
            let name = paragraph(card, entity_id, FONT_MEDIUM)?;
            let media = paragraph(card, "", FONT_SMALL)?;
            object_set_text_color(media, MUTED_COLOR, 0)?;
            set_hidden(media, true)?;
            let small = player || domain == Domain::Climate;
            let value = paragraph(card, "-", if small { FONT_SMALL } else { FONT_LARGE })?;
            let buttons_row = flex(card, FlexFlow::RowWrap)?;
            object_set_flex_align(
                buttons_row,
                FlexAlign::SpaceBetween,
                FlexAlign::Center,
                FlexAlign::Center,
            )?;
            let mut buttons = Vec::new();
            let mut target = 0;
            for &control in controls(domain) {
                let caption = match control {
                    Control::Toggle => {
                        let switch = switch_create(buttons_row)?;
                        object_set_size(switch, 60, 32)?;
                        object_add_state(switch, STATE_DISABLED)?;
                        buttons.push(CardButton {
                            object: switch,
                            caption: 0,
                            control,
                        });
                        continue;
                    }
                    Control::TurnOn => String::from(t!("controls.turn_on")),
                    Control::PlayPause => String::from(SYMBOL_PLAY),
                    Control::NextTrack => String::from(SYMBOL_NEXT),
                    Control::PreviousTrack => String::from(SYMBOL_PREVIOUS),
                    Control::VolumeUp => String::from("\u{f028}"),
                    Control::VolumeDown => String::from("\u{f027}"),
                    Control::TemperatureDown => String::from(SYMBOL_MINUS),
                    Control::TemperatureUp => String::from(SYMBOL_PLUS),
                    Control::Open => String::from(SYMBOL_UP),
                    Control::Stop => String::from(SYMBOL_STOP),
                    Control::Close => String::from(SYMBOL_DOWN),
                };
                // The target sits between the minus and the plus button.
                if control == Control::TemperatureUp {
                    target = label(buttons_row, "-", FONT_LARGE)?;
                }
                let variant = if matches!(control, Control::PlayPause | Control::TurnOn) {
                    PRIMARY
                } else {
                    OUTLINE
                };
                let (object, caption_object) = labelled_button(buttons_row, &caption, variant)?;
                if player {
                    object_set_size(object, percentage(19)?, layout::ACTION)?;
                    object_set_padding(object, 0)?;
                    object_set_font(caption_object, FONT_LARGE, 0)?;
                } else if matches!(domain, Domain::Climate | Domain::Cover) {
                    let width = if domain == Domain::Cover { 31 } else { 27 };
                    object_set_size(object, percentage(width)?, layout::ACTION)?;
                    object_set_padding(object, 0)?;
                    // Nothing to control before the first state.
                    object_add_state(object, STATE_DISABLED)?;
                }
                buttons.push(CardButton {
                    object,
                    caption: caption_object,
                    control,
                });
            }
            set_hidden(buttons_row, buttons.is_empty())?;
            let error = paragraph(card, "", FONT_SMALL)?;
            object_set_text_color(error, ERROR_COLOR, 0)?;
            set_hidden(error, true)?;
            Ok(Card {
                name,
                media,
                value,
                error,
                buttons,
                target,
                pending: None,
            })
        }
    }

    /// Reads every entity state and updates the cards. The events queued
    /// while the guest waited on the network are discarded at the end of
    /// the request, before the cards change, so a tap made during the
    /// refresh does not start another one right away and a click on an
    /// updated card is kept.
    fn refresh(&mut self) -> wasm::Result<()> {
        self.refresh_inner(false)
    }

    /// The refresh that directly follows an action: the action error stays
    /// visible through it.
    fn refresh_after_action(&mut self) -> wasm::Result<()> {
        self.refresh_inner(true)
    }

    fn refresh_inner(&mut self, keep_action_error: bool) -> wasm::Result<()> {
        let result = self.fetch_and_update();
        if !keep_action_error && self.error.is_none() {
            // A successful periodic or manual refresh brings the
            // "updated" line back.
            self.action_error = None;
        }
        result
    }

    /// Discards the window events queued while the guest was blocked. Called
    /// at the end of a blocking request, before its result changes the
    /// screen, so input for the updated controls is kept. The close request
    /// is the exception: the host sends it only once, so it is kept as a
    /// flag for the run loop.
    fn drain_events(&mut self) -> wasm::Result<()> {
        loop {
            let Some(EventRecord { kind: code, .. }) = next_window_event(self.window)? else {
                return Ok(());
            };
            if code == EVENT_CLOSE_REQUESTED {
                self.close_requested = true;
                return Ok(());
            }
        }
    }

    fn fetch_and_update(&mut self) -> wasm::Result<()> {
        let period = self
            .configuration
            .as_ref()
            .map_or(configuration::DEFAULT_REFRESH_SECONDS, |configuration| {
                configuration.refresh_seconds()
            });
        if self.configuration.is_none() || self.entities.is_empty() {
            return Ok(());
        }
        self.show_busy(t!("header.loading"))?;
        let Some(token) = self.token.clone() else {
            self.error = Some(Error::MissingToken);
            self.finish_refresh(period);
            return Ok(());
        };
        let results = match &self.configuration {
            Some(configuration) => {
                let entities = self.entities.clone();
                Endpoint::parse(&configuration.url)
                    .and_then(|endpoint| self.access.bearer(&mut Devices, &endpoint, &token))
                    .and_then(|token| {
                        api::refresh_states(&mut Devices, configuration, token, &entities)
                    })
            }
            None => return Ok(()),
        };
        // The blocking request is over: discard the events queued while the
        // guest waited on the network, before the cards change, so a click
        // on an updated card is kept while Loading is still shown.
        self.drain_events()?;
        let results = match results {
            Ok(results) => results,
            Err(error) => {
                self.error = Some(error);
                self.finish_refresh(period);
                return Ok(());
            }
        };
        // The refresh stops at a refused token, and copies the error to the end.
        let refused = matches!(results.last(), Some(Err(Error::Unauthorized)));
        if refused {
            self.refuse();
        }
        self.error = refused.then_some(Error::Unauthorized);
        for index in 0..self.entities.len() {
            match results.get(index).cloned().unwrap_or(Err(Error::Network)) {
                Ok(entity_state) => {
                    self.states[index] = Some(entity_state);
                    self.errors[index] = None;
                }
                Err(error) => {
                    self.errors[index] = Some(error.clone());
                    if self.error.is_none() {
                        self.error = Some(error);
                    }
                }
            }
            unsafe { self.update_card(index)? };
        }
        self.last_refresh = Some(Instant::now());
        self.finish_refresh(period);
        Ok(())
    }

    fn endpoint(&self) -> Option<Endpoint> {
        Endpoint::parse(&self.configuration.as_ref()?.url).ok()
    }

    /// Why the server refused the saved token, `None` if it did not.
    fn refusal(&self) -> Option<&Error> {
        self.access
            .refusal(&self.endpoint()?, self.token.as_deref()?)
    }

    /// Records a 401 answer to a request with the saved token.
    fn refuse(&mut self) {
        if let (Some(endpoint), Some(token)) = (self.endpoint(), &self.token) {
            self.access.refuse(&endpoint, token);
        }
    }

    /// The period counts from the end of the refresh. With a refused token,
    /// only the user starts a refresh: Home Assistant counts each refused
    /// request, and can ban the address of the device.
    fn finish_refresh(&mut self, period: u32) {
        let period = Duration::from_secs(u64::from(period));
        self.next_refresh = self.refusal().is_none().then(|| Instant::now() + period);
        self.shown_status.clear();
    }

    unsafe fn update_card(&mut self, index: usize) -> wasm::Result<()> {
        let entity_state = self.states.get(index).cloned().flatten();
        let error = self.errors.get(index).cloned().flatten();
        let domain = Domain::parse(&self.entities[index]);
        let card = &mut self.cards[index];
        unsafe {
            set_hidden(card.error, error.is_none())?;
            if let Some(error) = &error {
                set_text(card.error, &error_message(error))?;
            }
            if controls(domain) == [Control::Toggle] {
                let switch = card.buttons[0].object;
                let state = entity_state.as_ref().map(|entity| entity.state.as_str());
                let known = matches!(state, Some("on" | "off"));
                set_hidden(card.value, known)?;
                set_checked(switch, state == Some("on"))?;
                // A failed call keeps the switch enabled, so that the user can
                // try again. Other states, such as `unavailable`, disable it.
                if known {
                    object_remove_state(switch, STATE_DISABLED)?;
                } else {
                    object_add_state(switch, STATE_DISABLED)?;
                }
            }
            match &entity_state {
                None => set_text(card.value, "-")?,
                Some(entity_state) => {
                    set_text(card.name, entity_state.display_name())?;
                    let media = entity_state.media_text();
                    set_hidden(card.media, media.is_none())?;
                    if let Some(media) = &media {
                        set_text(card.media, media)?;
                    }
                    let mut value = entity_state.value_text();
                    if domain == Domain::Climate
                        && let Some(current) = entity_state.climate.current
                    {
                        let temperature = std::format!("{}°", rounded(current));
                        value = t!("climate.current", temperature = temperature, state = value)
                            .to_string();
                    }
                    if domain == Domain::MediaPlayer
                        && let Some(volume) = entity_state.volume_text()
                    {
                        value = std::format!("{value}, {volume}");
                    }
                    set_text(card.value, &value)?;
                    if domain == Domain::Climate {
                        let text = match card.pending {
                            Some(pending) => std::format!("{}°", rounded(pending)),
                            None => entity_state.climate.target_text(),
                        };
                        set_text(card.target, &text)?;
                    }
                    for button in &card.buttons {
                        if matches!(domain, Domain::Climate | Domain::Cover) {
                            let offered =
                                button.control.is_offered(entity_state.supported_features);
                            set_hidden(button.object, !offered)?;
                            // A thermostat with a range, or without a target,
                            // has no single value to step.
                            let usable = entity_state.state != "unavailable"
                                && (domain == Domain::Cover
                                    || entity_state.climate.target.is_some());
                            if usable {
                                object_remove_state(button.object, STATE_DISABLED)?;
                            } else {
                                object_add_state(button.object, STATE_DISABLED)?;
                            }
                        }
                        if button.control == Control::PlayPause {
                            let symbol = if entity_state.state == "playing" {
                                SYMBOL_PAUSE
                            } else {
                                SYMBOL_PLAY
                            };
                            set_text(button.caption, symbol)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Calls the service of a card control, then refreshes the states.
    fn act(&mut self, card_index: usize, control: Control) -> wasm::Result<()> {
        let Some(entity_id) = self.entities.get(card_index).cloned() else {
            return Ok(());
        };
        self.show_busy(t!("header.loading"))?;
        self.action_error = None;
        let body = service::service_body(&entity_id);
        self.call(&entity_id, control.service(), &body);
        self.refresh_after_action()
    }

    /// Calls one service of an entity. A failure is kept in its own slot: the
    /// refresh that follows reports its own errors.
    fn call(&mut self, entity_id: &str, service: &str, body: &str) {
        let Some(configuration) = &self.configuration else {
            return;
        };
        let result = match (Endpoint::parse(&configuration.url), &self.token) {
            (Err(error), _) => Err(error),
            (Ok(_), None) => Err(Error::MissingToken),
            (Ok(endpoint), Some(token)) => self
                .access
                .bearer(&mut Devices, &endpoint, token)
                .and_then(|token| {
                    let domain = domain_of(entity_id);
                    api::call_service(&mut Devices, &endpoint, token, domain, service, body)
                }),
        };
        if let Err(error) = result {
            if error == Error::Unauthorized {
                self.refuse();
            }
            self.action_error = Some(error);
        }
    }

    /// Steps the target of a thermostat card. It is sent after a pause, so
    /// that fast taps make one request.
    fn adjust(&mut self, card_index: usize, up: bool) -> wasm::Result<()> {
        let Some(climate) = self.states[card_index].as_ref().map(|state| state.climate) else {
            return Ok(());
        };
        let card = &mut self.cards[card_index];
        let Some(target) = card.pending.or(climate.target) else {
            return Ok(());
        };
        let next = climate.stepped(target, up);
        if next == target {
            return Ok(());
        }
        card.pending = Some(next);
        self.send_due = Some(Instant::now() + SEND_PAUSE);
        unsafe { set_text(card.target, &std::format!("{}°", rounded(next))) }
    }

    /// Sends the targets that wait, then refreshes the states.
    fn send_targets(&mut self) -> wasm::Result<()> {
        if self.send_due.take().is_none() {
            return Ok(());
        }
        self.show_busy(t!("header.loading"))?;
        self.action_error = None;
        for card_index in 0..self.cards.len() {
            if let Some(target) = self.cards[card_index].pending.take() {
                let entity_id = self.entities[card_index].clone();
                let body = service::temperature_body(&entity_id, target);
                self.call(&entity_id, Control::TemperatureUp.service(), &body);
            }
        }
        self.refresh_after_action()
    }

    fn show_notice(&mut self) -> wasm::Result<()> {
        let text = if let Some(invalid) = &self.startup_invalid {
            Some(String::from(invalid_message(*invalid)))
        } else if let Some(error) = &self.startup_error {
            Some(error_message(error))
        } else if self.configuration.is_none() {
            Some(String::from(t!("main.not_configured")))
        } else if self.entities.is_empty() {
            Some(String::from(t!("main.no_entities")))
        } else {
            None
        };
        unsafe {
            set_hidden(self.notice, text.is_none())?;
            set_text(self.notice, text.as_deref().unwrap_or(""))?;
        }
        Ok(())
    }

    /// Status line: the error of the last refresh, else the time since it.
    fn update_status(&mut self) -> wasm::Result<()> {
        let (text, color) = match (&self.action_error, &self.error, self.last_refresh) {
            (Some(error), _, _) => (error_message(error), ERROR_COLOR),
            (None, Some(error), _) => (error_message(error), ERROR_COLOR),
            (None, None, Some(last)) => (
                t!("header.updated", age = age(last.elapsed().as_secs())).to_string(),
                MUTED_COLOR,
            ),
            (None, None, None) => (String::new(), MUTED_COLOR),
        };
        if text != self.shown_status {
            unsafe {
                set_text(self.status, &text)?;
                object_set_text_color(self.status, color, 0)?;
            }
            self.shown_status = text;
        }
        Ok(())
    }

    fn handle(&mut self, code: u32, target: ObjectHandle) -> wasm::Result<()> {
        // The close request must reach the run loop even while the settings
        // are open: the host sends it only once.
        if code == EVENT_CLOSE_REQUESTED {
            self.close_requested = true;
            return Ok(());
        }
        if let Some(settings) = &mut self.settings {
            let mut context = Context {
                storage: self.storage.as_ref(),
                access: &mut self.access,
                close_requested: &mut self.close_requested,
            };
            match unsafe { settings.handle(code, target, &mut context)? } {
                Outcome::Stay => (),
                Outcome::Close => {
                    self.close_settings()?;
                    self.show_notice()?;
                }
                Outcome::Saved(configuration) => {
                    self.close_settings()?;
                    self.apply_saved(*configuration)?;
                }
            }
            return Ok(());
        }
        if code != EventCode::Clicked as u32 {
            return Ok(());
        }
        if target == self.settings_button {
            return self.open_settings();
        }
        if target == self.refresh_button {
            self.access.retry();
            if self.send_due.is_some() {
                return self.send_targets();
            }
            return self.refresh();
        }
        for (card_index, card) in self.cards.iter().enumerate() {
            for button in &card.buttons {
                if button.object == target {
                    let control = button.control;
                    if control == Control::Toggle {
                        // Only the next confirmed state may move the switch.
                        let checked = self.states[card_index]
                            .as_ref()
                            .is_some_and(|state| state.state == "on");
                        unsafe { set_checked(target, checked)? };
                    }
                    return match control {
                        Control::TemperatureDown => self.adjust(card_index, false),
                        Control::TemperatureUp => self.adjust(card_index, true),
                        _ => self.act(card_index, control),
                    };
                }
            }
        }
        Ok(())
    }

    pub fn run(&mut self) -> wasm::Result<()> {
        self.start()?;
        loop {
            if self.close_requested {
                unsafe { delete(self.window)? };
                return Ok(());
            }
            while let Some(EventRecord {
                kind: code, target, ..
            }) = next_window_event(self.window)?
            {
                if code == EVENT_CLOSE_REQUESTED {
                    self.close_requested = true;
                    break;
                }
                self.handle(code, target)?;
                // A handler can drain a close request after its refresh:
                // handle no more events after it.
                if self.close_requested {
                    break;
                }
            }
            if !self.close_requested
                && let Some(settings) = &mut self.settings
            {
                let mut context = Context {
                    storage: self.storage.as_ref(),
                    access: &mut self.access,
                    close_requested: &mut self.close_requested,
                };
                unsafe { settings.poll_import(&mut context)? };
            }
            // Do not start a refresh, which can block until the network
            // timeout, once the window must close.
            if self.close_requested {
                continue;
            }
            if self.send_due.is_some_and(|due| Instant::now() >= due) {
                self.send_targets()?;
            }
            // A periodic refresh waits for the targets: it discards the taps
            // made while it runs.
            if self.settings.is_none()
                && self.send_due.is_none()
                && self.next_refresh.is_some_and(|next| Instant::now() >= next)
            {
                self.refresh()?;
            }
            if self.settings.is_none() {
                self.update_status()?;
            }
            let timeout = if self
                .settings
                .as_ref()
                .is_some_and(|settings| settings.is_importing())
            {
                50
            } else if self.settings.is_some() {
                WAIT_WITHOUT_TIME_LIMIT
            } else {
                let now = Instant::now();
                let mut deadline = self.send_due.or(self.next_refresh);
                if self.action_error.is_none()
                    && self.error.is_none()
                    && let Some(last) = self.last_refresh
                {
                    let elapsed = now.saturating_duration_since(last).as_secs();
                    let next_step = if elapsed < 60 {
                        elapsed + 1
                    } else if elapsed < 3_600 {
                        (elapsed / 60 + 1) * 60
                    } else {
                        (elapsed / 3_600 + 1) * 3_600
                    };
                    let age_deadline = last + Duration::from_secs(next_step);
                    deadline = Some(match deadline {
                        Some(existing) => existing.min(age_deadline),
                        None => age_deadline,
                    });
                }
                match deadline {
                    Some(deadline) => deadline
                        .saturating_duration_since(now)
                        .as_millis()
                        .min(u128::from(u32::MAX)) as u32,
                    None => WAIT_WITHOUT_TIME_LIMIT,
                }
            };
            if timeout != 0 {
                wait_window_event(self.window, timeout)?;
            }
        }
    }
}
