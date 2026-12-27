#![cfg(all(
    feature = "engine_wasmi",
    feature = "graphics",
    feature = "memory_32",
    not(feature = "memory_64")
))]
//! Tests the Home Assistant guest with a scripted HTTP device and headless display.

#[path = "support/applications.rs"]
mod applications;
testing_support::instantiate_global_allocator!();
#[path = "support/file_browser.rs"]
mod file_browser;
#[path = "support/localization.rs"]
mod localization;
#[path = "support/graphics.rs"]
mod support;

use core::{
    ffi::CStr,
    future::poll_fn,
    task::{Context, Poll, Waker},
    time::Duration,
};
use std::{
    ffi::CString,
    path::PathBuf,
    sync::{Mutex, OnceLock},
};
use xila::task;
use xila::{
    file_system::{DirectBaseOperations, DirectCharacterDevice, MountOperations, Path, Size},
    graphics::{Manager, lvgl},
};

fn text(key: &str) -> String {
    localization::text("home_assistant", key)
}

fn response(head_status: &str, body: &str) -> Vec<u8> {
    std::format!("{head_status}\r\nContent-Type: application/json\r\n\r\n{body}").into_bytes()
}

const LIGHT: &str = include_str!("../../home_assistant/tests/fixtures/light.json");
const SWITCH: &str = include_str!("../../home_assistant/tests/fixtures/switch.json");
const SENSOR: &str = include_str!("../../home_assistant/tests/fixtures/sensor.json");
const MEDIA_PLAYER: &str = include_str!("../../home_assistant/tests/fixtures/media_player.json");
const CLIMATE: &str = include_str!("../../home_assistant/tests/fixtures/climate.json");
const COVER: &str = include_str!("../../home_assistant/tests/fixtures/cover.json");
const SERVICE: &str = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n[]";
const SERVICE_ERROR: &str =
    "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\n\r\n{}";
const UNAUTHORIZED: &str = "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\n\r\n{}";
const MISSING: &str = "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\n\r\n{}";
const AREAS_ANSWER: &str = "living_room|Living room\nkitchen|Kitchen\n";
const LIVING_ROOM_ANSWER: &str = "light.living_room|Living room\nswitch.pump|Pump\n";
const NO_AREA_ANSWER: &str = "sensor.stray|Stray sensor\n";
const SIGN_IN_FORM: &str = r#"{"type":"form","flow_id":"f10w","step_id":"init","errors":{}}"#;
const SIGN_IN_REFUSED: &str =
    r#"{"type":"form","flow_id":"f10w","step_id":"init","errors":{"base":"invalid_auth"}}"#;
const SIGN_IN_CODE: &str = r#"{"type":"form","flow_id":"f10w","step_id":"mfa","errors":{}}"#;
const SIGN_IN_DONE: &str = r#"{"type":"create_entry","flow_id":"f10w","result":"c0de"}"#;
const SIGN_IN_TOKENS: &str =
    r#"{"access_token":"access-token","refresh_token":"5ec2e7","expires_in":1800}"#;
const TOKEN_ENDED: &str = "HTTP/1.1 400 Bad Request\r\n\r\n{\"error\":\"invalid_grant\"}";
const BAD_GATEWAY: &str = "HTTP/1.1 502 Bad Gateway\r\n\r\n";
/// The device can hold the next response until the test releases it.
#[derive(Default)]
struct ScriptedHomeAssistant {
    state: Mutex<ServerState>,
}

#[derive(Default)]
struct ServerState {
    requests: Vec<Vec<u8>>,
    response: Vec<u8>,
    fail_service_calls: bool,
    /// Replaces the answer to a request for an access token.
    token_answer: Option<&'static str>,
    hold_response: bool,
    reader: Option<Waker>,
}

impl ScriptedHomeAssistant {
    fn hold_next_response(&self) {
        let mut state = self.state.lock().unwrap();
        assert!(state.response.is_empty());
        assert!(!state.hold_response);
        state.hold_response = true;
    }

    async fn wait_for_held_response(&self, request_prefix: &str) {
        for _ in 0..1000 {
            {
                let state = self.state.lock().unwrap();
                if state.reader.is_some() {
                    let request = state.requests.last().unwrap();
                    assert!(
                        request.starts_with(request_prefix.as_bytes()),
                        "expected {request_prefix:?}, got {}",
                        String::from_utf8_lossy(request),
                    );
                    return;
                }
            }
            task::sleep(Duration::from_millis(10)).await;
        }
        panic!("the guest did not wait for a response to {request_prefix:?}");
    }

    fn release_response(&self) {
        let reader = {
            let mut state = self.state.lock().unwrap();
            state.hold_response = false;
            state.reader.take().unwrap()
        };
        reader.wake();
    }

    fn set_token_answer(&self, answer: Option<&'static str>) {
        self.state.lock().unwrap().token_answer = answer;
    }

    fn requests(&self, expected: usize) -> Vec<Vec<u8>> {
        let state = self.state.lock().unwrap();
        assert_eq!(
            state.requests.len(),
            expected,
            "requests: {:?}",
            state
                .requests
                .iter()
                .map(|request| String::from_utf8_lossy(request)
                    .lines()
                    .next()
                    .unwrap()
                    .to_owned())
                .collect::<Vec<_>>(),
        );
        state.requests.clone()
    }

    fn template_answer(&self, request: &[u8]) -> Vec<u8> {
        let text = String::from_utf8_lossy(request);
        let answer = if text.contains("area_entities('living_room')") {
            LIVING_ROOM_ANSWER
        } else if text.contains("not in in_areas") {
            NO_AREA_ANSWER
        } else {
            AREAS_ANSWER
        };
        std::format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\n{answer}").into_bytes()
    }

    fn answer(&self, request: &[u8], fail_service_calls: bool) -> Vec<u8> {
        let text = String::from_utf8_lossy(request);
        let line = text.lines().next().unwrap_or("");
        if let Some(path) = line.strip_prefix("POST /auth/") {
            let answer = if path.starts_with("login_flow ") {
                SIGN_IN_FORM
            } else if path.starts_with("login_flow/f10w ") {
                if text.ends_with(r#","username":"olivia","password":"factor"}"#) {
                    SIGN_IN_CODE
                } else if text.ends_with(r#","username":"olivia","password":"secret"}"#)
                    || text.ends_with(r#","code":"123456"}"#)
                {
                    SIGN_IN_DONE
                } else {
                    SIGN_IN_REFUSED
                }
            } else {
                SIGN_IN_TOKENS
            };
            response("HTTP/1.1 200 OK", answer)
        } else if text.contains("Bearer bad-token") {
            UNAUTHORIZED.as_bytes().to_vec()
        } else if line.starts_with("POST /api/template ") {
            if text.contains("Bearer user-token")
                || (text.contains("area_entities(") && text.contains("Bearer area-token"))
            {
                // The template endpoint needs an administrator account.
                UNAUTHORIZED.as_bytes().to_vec()
            } else {
                self.template_answer(request)
            }
        } else if line.starts_with("POST /api/services/") {
            if fail_service_calls {
                SERVICE_ERROR.as_bytes().to_vec()
            } else {
                SERVICE.as_bytes().to_vec()
            }
        } else if line.starts_with("GET /api/states/light.living_room ") {
            response("HTTP/1.1 200 OK", LIGHT)
        } else if line.starts_with("GET /api/states/switch.pump ") {
            response("HTTP/1.1 200 OK", SWITCH)
        } else if line.starts_with("GET /api/states/sensor.outdoor_temperature ") {
            response("HTTP/1.1 200 OK", SENSOR)
        } else if line.starts_with("GET /api/states/climate.living_room ") {
            response("HTTP/1.1 200 OK", CLIMATE)
        } else if line.starts_with("GET /api/states/cover.garage ") {
            response("HTTP/1.1 200 OK", COVER)
        } else if line.starts_with("GET /api/states/media_player.television ") {
            response("HTTP/1.1 200 OK", MEDIA_PLAYER)
        } else {
            MISSING.as_bytes().to_vec()
        }
    }
}

impl MountOperations for ScriptedHomeAssistant {}
impl DirectCharacterDevice for ScriptedHomeAssistant {}

impl DirectBaseOperations for ScriptedHomeAssistant {
    fn read(
        &self,
        context: &mut Context<'_>,
        buffer: &mut [u8],
        _: Size,
    ) -> Poll<xila::io_error::Result<usize>> {
        let mut state = self.state.lock().unwrap();
        if state.hold_response && !state.response.is_empty() {
            state.reader = Some(context.waker().clone());
            return Poll::Pending;
        }
        let count = buffer.len().min(state.response.len());
        buffer[..count].copy_from_slice(&state.response[..count]);
        state.response.drain(..count);
        Poll::Ready(Ok(count))
    }

    fn write(
        &self,
        _: &mut Context<'_>,
        buffer: &[u8],
        _: Size,
    ) -> Poll<xila::io_error::Result<usize>> {
        let mut state = self.state.lock().unwrap();
        assert!(state.response.is_empty());
        state.response = match state.token_answer {
            Some(answer) if buffer.starts_with(b"POST /auth/token ") => answer.into(),
            _ => self.answer(buffer, state.fail_service_calls),
        };
        state.requests.push(buffer.to_vec());
        Poll::Ready(Ok(buffer.len()))
    }
}

unsafe fn find_label(root: *mut lvgl::lv_obj_t, text: &str) -> bool {
    unsafe {
        if lvgl::lv_obj_has_class(root, &lvgl::lv_label_class)
            && CStr::from_ptr(lvgl::lv_label_get_text(root)).to_bytes() == text.as_bytes()
        {
            return true;
        }
        (0..lvgl::lv_obj_get_child_count(root))
            .any(|index| find_label(lvgl::lv_obj_get_child(root, index as i32), text))
    }
}

/// First button whose caption label holds `caption`.
unsafe fn find_button(root: *mut lvgl::lv_obj_t, caption: &str) -> *mut lvgl::lv_obj_t {
    unsafe {
        if lvgl::lv_obj_has_class(root, &lvgl::lv_button_class) {
            for index in 0..lvgl::lv_obj_get_child_count(root) {
                let child = lvgl::lv_obj_get_child(root, index as i32);
                if lvgl::lv_obj_has_class(child, &lvgl::lv_label_class)
                    && CStr::from_ptr(lvgl::lv_label_get_text(child)).to_bytes()
                        == caption.as_bytes()
                {
                    return root;
                }
            }
        }
        for index in 0..lvgl::lv_obj_get_child_count(root) {
            let found = find_button(lvgl::lv_obj_get_child(root, index as i32), caption);
            if !found.is_null() {
                return found;
            }
        }
        core::ptr::null_mut()
    }
}

/// First visible switch in the subtree of `object`.
unsafe fn first_switch(object: *mut lvgl::lv_obj_t) -> *mut lvgl::lv_obj_t {
    unsafe {
        if lvgl::lv_obj_has_flag(object, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN) {
            return core::ptr::null_mut();
        }
        if lvgl::lv_obj_has_class(object, &lvgl::lv_switch_class) {
            return object;
        }
        for index in 0..lvgl::lv_obj_get_child_count(object) {
            let found = first_switch(lvgl::lv_obj_get_child(object, index as i32));
            if !found.is_null() {
                return found;
            }
        }
        core::ptr::null_mut()
    }
}

/// First text field in the subtree of `object`.
unsafe fn find_textarea(object: *mut lvgl::lv_obj_t) -> *mut lvgl::lv_obj_t {
    unsafe {
        if lvgl::lv_obj_has_class(object, &lvgl::lv_textarea_class) {
            return object;
        }
        for index in 0..lvgl::lv_obj_get_child_count(object) {
            let found = find_textarea(lvgl::lv_obj_get_child(object, index as i32));
            if !found.is_null() {
                return found;
            }
        }
        core::ptr::null_mut()
    }
}

/// First text field that follows the caption label `caption`, in its parent
/// or in the subtree of a following sibling (a row holding the field).
unsafe fn find_field(root: *mut lvgl::lv_obj_t, caption: &str) -> *mut lvgl::lv_obj_t {
    unsafe {
        if lvgl::lv_obj_has_class(root, &lvgl::lv_label_class)
            && CStr::from_ptr(lvgl::lv_label_get_text(root)).to_bytes() == caption.as_bytes()
        {
            let parent = lvgl::lv_obj_get_parent(root);
            let count = lvgl::lv_obj_get_child_count(parent);
            let own = (0..count)
                .find(|index| lvgl::lv_obj_get_child(parent, *index as i32) == root)
                .unwrap_or(0);
            for index in own + 1..count {
                let found = find_textarea(lvgl::lv_obj_get_child(parent, index as i32));
                if !found.is_null() {
                    return found;
                }
            }
        }
        for index in 0..lvgl::lv_obj_get_child_count(root) {
            let found = find_field(lvgl::lv_obj_get_child(root, index as i32), caption);
            if !found.is_null() {
                return found;
            }
        }
        core::ptr::null_mut()
    }
}

/// Whether a label or a text field in the subtree of `object` holds `text`.
unsafe fn holds_text(object: *mut lvgl::lv_obj_t, text: &str) -> bool {
    unsafe {
        let content = if lvgl::lv_obj_has_class(object, &lvgl::lv_textarea_class) {
            Some(lvgl::lv_textarea_get_text(object))
        } else if lvgl::lv_obj_has_class(object, &lvgl::lv_label_class) {
            Some(lvgl::lv_label_get_text(object).cast_const())
        } else {
            None
        };
        content.is_some_and(|content| CStr::from_ptr(content).to_string_lossy().contains(text))
            || (0..lvgl::lv_obj_get_child_count(object))
                .any(|index| holds_text(lvgl::lv_obj_get_child(object, index as i32), text))
    }
}

/// The settings say that a token is saved, without a field and without the token.
async fn assert_token_not_shown(manager: &Manager, token: &str) {
    wait_label(manager, &text("settings.token_set")).await;
    let root = manager
        .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
        .await
        .unwrap() as *mut lvgl::lv_obj_t;
    let _lock = manager.synchronous_lock();
    unsafe {
        assert!(
            !holds_text(root, token),
            "the settings hold the saved token"
        );
        assert!(find_button(root, &text("settings.show")).is_null());
    }
}

/// The switch of the row whose label holds `row_text`.
unsafe fn find_switch(root: *mut lvgl::lv_obj_t, row_text: &str) -> *mut lvgl::lv_obj_t {
    unsafe {
        if lvgl::lv_obj_has_class(root, &lvgl::lv_switch_class) {
            let parent = lvgl::lv_obj_get_parent(root);
            for index in 0..lvgl::lv_obj_get_child_count(parent) {
                let child = lvgl::lv_obj_get_child(parent, index as i32);
                if lvgl::lv_obj_has_class(child, &lvgl::lv_label_class)
                    && CStr::from_ptr(lvgl::lv_label_get_text(child)).to_bytes()
                        == row_text.as_bytes()
                {
                    return root;
                }
            }
        }
        for index in 0..lvgl::lv_obj_get_child_count(root) {
            let found = find_switch(lvgl::lv_obj_get_child(root, index as i32), row_text);
            if !found.is_null() {
                return found;
            }
        }
        core::ptr::null_mut()
    }
}

/// Sets the switch of the row labelled `row_text` and reports the change.
async fn set_switch(manager: &Manager, row_text: &str, checked: bool) {
    let root = manager
        .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
        .await
        .unwrap() as *mut lvgl::lv_obj_t;
    let _lock = manager.synchronous_lock();
    unsafe {
        let switch = find_switch(root, row_text);
        assert!(!switch.is_null(), "no switch in row {row_text:?}");
        if checked {
            lvgl::lv_obj_add_state(switch, lvgl::LV_STATE_CHECKED);
        } else {
            lvgl::lv_obj_remove_state(switch, lvgl::LV_STATE_CHECKED);
        }
        lvgl::lv_obj_send_event(
            switch,
            lvgl::lv_event_code_t_LV_EVENT_VALUE_CHANGED,
            core::ptr::null_mut(),
        );
    }
}

async fn wait_label(manager: &Manager, text: &str) {
    for _ in 0..1000 {
        if manager
            .with_lvgl(|lvgl| manager.get_window_count(lvgl))
            .await
            .unwrap()
            != 0
        {
            let root = manager
                .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
                .await
                .unwrap() as *mut lvgl::lv_obj_t;
            let found = {
                let _lock = manager.synchronous_lock();
                unsafe { find_label(root, text) }
            };
            if found {
                return;
            }
        }
        xila::task::sleep(Duration::from_millis(10)).await;
    }
    panic!("Home Assistant did not display {text:?}");
}

/// Waits until no label of the window shows `text`.
async fn wait_no_label(manager: &Manager, text: &str) {
    for _ in 0..1000 {
        if manager
            .with_lvgl(|lvgl| manager.get_window_count(lvgl))
            .await
            .unwrap()
            != 0
        {
            let root = manager
                .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
                .await
                .unwrap() as *mut lvgl::lv_obj_t;
            let found = {
                let _lock = manager.synchronous_lock();
                unsafe { find_label(root, text) }
            };
            if !found {
                return;
            }
        }
        xila::task::sleep(Duration::from_millis(10)).await;
    }
    panic!("Home Assistant still displays {text:?}");
}

async fn wait_refresh_finished(manager: &Manager) {
    wait_no_label(manager, &text("header.loading")).await;
}

/// The text of the field that follows the caption `caption`.
async fn field_text(manager: &Manager, caption: &str) -> String {
    let root = manager
        .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
        .await
        .unwrap() as *mut lvgl::lv_obj_t;
    let _lock = manager.synchronous_lock();
    unsafe {
        let field = find_field(root, caption);
        assert!(!field.is_null(), "no field after caption {caption:?}");
        CStr::from_ptr(lvgl::lv_textarea_get_text(field))
            .to_string_lossy()
            .into_owned()
    }
}

/// Waits until the field that follows the caption `caption` holds `expected`.
async fn wait_field_text(manager: &Manager, caption: &str, expected: &str) {
    for _ in 0..1000 {
        if manager
            .with_lvgl(|lvgl| manager.get_window_count(lvgl))
            .await
            .unwrap()
            != 0
            && field_text(manager, caption).await == expected
        {
            return;
        }
        xila::task::sleep(Duration::from_millis(10)).await;
    }
    panic!("the field after {caption:?} did not show {expected:?}");
}

/// Waits until the guest finished building the settings screen. The guest
/// yields between host calls while it builds, so a label of the first widget
/// alone is not enough: wait for the add buttons, built last.
async fn wait_settings_ready(manager: &Manager) {
    wait_label(manager, &text("settings.add_from_server")).await;
}

/// Taps the button whose caption is `caption`.
async fn tap(manager: &Manager, caption: &str) {
    let root = manager
        .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
        .await
        .unwrap() as *mut lvgl::lv_obj_t;
    let _lock = manager.synchronous_lock();
    unsafe {
        let button = find_button(root, caption);
        assert!(!button.is_null(), "no button with caption {caption:?}");
        lvgl::lv_obj_send_event(
            button,
            lvgl::lv_event_code_t_LV_EVENT_CLICKED,
            core::ptr::null_mut(),
        );
    }
}

/// Gives the focus to the button whose caption is `caption`, as a tap does.
async fn focus_button(manager: &Manager, caption: &str) {
    let root = manager
        .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
        .await
        .unwrap() as *mut lvgl::lv_obj_t;
    let _lock = manager.synchronous_lock();
    unsafe { lvgl::lv_group_focus_obj(find_button(root, caption)) };
}

/// Whether the field that follows the caption `caption` has the focus.
async fn has_focus(manager: &Manager, caption: &str) -> bool {
    let root = manager
        .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
        .await
        .unwrap() as *mut lvgl::lv_obj_t;
    let _lock = manager.synchronous_lock();
    unsafe {
        let field = find_field(root, caption);
        let group = lvgl::lv_obj_get_group(field);
        assert!(!group.is_null(), "the field has no group");
        lvgl::lv_group_get_focused(group) == field
    }
}

/// Taps the first switch, which belongs to the first toggle card.
async fn tap_switch(manager: &Manager) {
    let root = manager
        .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
        .await
        .unwrap() as *mut lvgl::lv_obj_t;
    let _lock = manager.synchronous_lock();
    unsafe {
        let switch = first_switch(root);
        assert!(!switch.is_null(), "no switch");
        lvgl::lv_obj_send_event(
            switch,
            lvgl::lv_event_code_t_LV_EVENT_CLICKED,
            core::ptr::null_mut(),
        );
    }
}

/// Waits until the first switch shows `checked` and accepts input.
async fn wait_switch(manager: &Manager, checked: bool) {
    for _ in 0..1000 {
        let root = manager
            .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
            .await
            .unwrap() as *mut lvgl::lv_obj_t;
        let state = {
            let _lock = manager.synchronous_lock();
            unsafe {
                let switch = first_switch(root);
                assert!(!switch.is_null(), "no switch");
                (
                    lvgl::lv_obj_has_state(switch, lvgl::LV_STATE_CHECKED as lvgl::lv_state_t),
                    lvgl::lv_obj_has_state(switch, lvgl::lv_state_t_LV_STATE_DISABLED),
                )
            }
        };
        if state == (checked, false) {
            return;
        }
        xila::task::sleep(Duration::from_millis(10)).await;
    }
    panic!("the switch did not show checked = {checked}");
}

/// Types `value` into the field that follows the caption `caption`. The text
/// is set as-is, without lifting the maximum length: with the limit set, LVGL
/// sends one insert event per character, and a long value would flood the
/// host event queue and drop later events, so the values typed here stay
/// short on purpose.
async fn type_into(manager: &Manager, caption: &str, value: &str) {
    let root = manager
        .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
        .await
        .unwrap() as *mut lvgl::lv_obj_t;
    let _lock = manager.synchronous_lock();
    unsafe {
        let field = find_field(root, caption);
        assert!(!field.is_null(), "no field after caption {caption:?}");
        let text = CString::new(value).unwrap();
        lvgl::lv_textarea_set_text(field, text.as_ptr());
        lvgl::lv_obj_send_event(
            field,
            lvgl::lv_event_code_t_LV_EVENT_VALUE_CHANGED,
            core::ptr::null_mut(),
        );
    }
}

/// The maximum length of the field that follows the caption `caption`.
async fn field_max_length(manager: &Manager, caption: &str) -> u32 {
    let root = manager
        .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
        .await
        .unwrap() as *mut lvgl::lv_obj_t;
    let _lock = manager.synchronous_lock();
    unsafe {
        let field = find_field(root, caption);
        assert!(!field.is_null(), "no field after caption {caption:?}");
        lvgl::lv_textarea_get_max_length(field)
    }
}

/// The media control glyphs must exist in the icon font the buttons use.
async fn assert_media_glyphs(manager: &Manager) {
    let root = manager
        .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
        .await
        .unwrap() as *mut lvgl::lv_obj_t;
    let _lock = manager.synchronous_lock();
    unsafe {
        let button = find_button(root, "\u{F04C}");
        assert!(!button.is_null(), "no play or pause button");
        let caption = lvgl::lv_obj_get_child(button, 0);
        let font = lvgl::lv_obj_get_style_text_font(caption, 0);
        assert!(!font.is_null(), "the caption has no font");
        for codepoint in [0xF027u32, 0xF028, 0xF048, 0xF04B, 0xF04C, 0xF051] {
            let mut descriptor: lvgl::lv_font_glyph_dsc_t = core::mem::zeroed();
            assert!(
                lvgl::lv_font_get_glyph_dsc(font, &mut descriptor, codepoint, 0),
                "the icon font has no glyph for U+{codepoint:04X}"
            );
        }
    }
}

async fn send_close(manager: &Manager) {
    let root = manager
        .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
        .await
        .unwrap();
    manager
        .with_lvgl(|lvgl| manager.send_window_close_request(lvgl, root))
        .await
        .unwrap();
}

/// Waits for the guest to exit. The host sends the close request only once,
/// so no resend here: a dropped one would be a bug.
async fn wait_join(manager: &Manager, handle: xila::task::JoinHandle<isize>) {
    let mut join = core::pin::pin!(handle.join());
    for _ in 0..100 {
        if let Poll::Ready(status) =
            poll_fn(|context| Poll::Ready(join.as_mut().poll(context))).await
        {
            assert_eq!(status, 0);
            assert_eq!(
                manager
                    .with_lvgl(|lvgl| manager.get_window_count(lvgl))
                    .await
                    .unwrap(),
                0
            );
            return;
        }
        xila::task::sleep(Duration::from_millis(100)).await;
    }
    panic!("Home Assistant did not exit");
}

/// Sends one close request and waits for the exit.
async fn close_and_join(manager: &Manager, handle: xila::task::JoinHandle<isize>) {
    send_close(manager).await;
    wait_join(manager, handle).await;
}

const CONFIGURATION_PATH: &str =
    "/users/administrator/applications/home_assistant/configuration/configuration.json";
const TOKEN_PATH: &str = "/users/administrator/applications/home_assistant/configuration/token";
const EXECUTABLE_PATH: &str = "/applications/executables/home_assistant";
const STATE_REQUEST: &str = "GET /api/states/";
const SERVICE_REQUEST: &str = "POST /api/services/light/toggle ";
const TEMPLATE_REQUEST: &str = "POST /api/template ";

const CONFIGURATION: &[u8] = br#"{
    "url": "http://homeassistant.local:8123",
    "refresh_seconds": 86400,
    "entities": ["light.living_room", "sensor.outdoor_temperature", "media_player.television", "light.missing"]
}"#;

struct Fixture {
    standard: xila::executable::Standard<'static>,
    task: task::TaskIdentifier,
    administrator: xila::users::UserIdentifier,
    manager: &'static Manager,
    server: &'static ScriptedHomeAssistant,
}

impl Fixture {
    async fn new() -> Self {
        Self::with_files(&[]).await
    }

    async fn with_files(files: &[(&str, &[u8])]) -> Self {
        let mut standard = testing::initialize(false, false).await;
        let manager = support::manager().await;
        let context = support::context(&standard, Some(manager));
        standard.context = context;
        let virtual_file_system = context.virtual_file_system;
        let task = context.task_manager.get_current_task_identifier().await;

        static BINARY: OnceLock<PathBuf> = OnceLock::new();
        let binary = BINARY.get_or_init(|| applications::build("xila-home-assistant").unwrap());
        testing::load_file(virtual_file_system, binary, EXECUTABLE_PATH)
            .await
            .unwrap();
        wasm::WasmExecutable::new(wasm::WasmiEngine::DEFAULT)
            .mount(context, task, "/applications/executables/wasm")
            .await
            .unwrap();

        let server = Box::leak(Box::new(ScriptedHomeAssistant::default()));
        virtual_file_system
            .mount_static(
                task,
                Path::from_str("/devices/network/http_client"),
                xila::virtual_file_system::ItemStatic::CharacterDevice(server),
            )
            .await
            .unwrap();

        for &(path, contents) in files {
            xila::virtual_file_system::File::write_to_path(
                virtual_file_system,
                task,
                path,
                contents,
            )
            .await
            .unwrap();
        }

        let administrator = context
            .users_manager
            .get_user_identifier("administrator")
            .unwrap();
        virtual_file_system
            .ensure_user_home(task, administrator)
            .await
            .unwrap();
        context.task_manager.set_user(task, administrator).unwrap();

        Self {
            standard,
            task,
            administrator,
            manager,
            server,
        }
    }

    async fn configure(&self, token: Option<&[u8]>) {
        self.standard
            .context
            .virtual_file_system
            .ensure_user_application_directories(self.task, self.administrator, "home_assistant")
            .await
            .unwrap();
        self.write_file(CONFIGURATION_PATH, CONFIGURATION).await;
        if let Some(token) = token {
            self.write_file(TOKEN_PATH, token).await;
        }
    }

    async fn write_file(&self, path: &str, contents: &[u8]) {
        xila::virtual_file_system::File::write_to_path(
            self.standard.context.virtual_file_system,
            self.task,
            path,
            contents,
        )
        .await
        .unwrap();
    }

    async fn read_file(&self, path: &str) -> Vec<u8> {
        let mut buffer = Vec::new();
        xila::virtual_file_system::File::read_from_path(
            self.standard.context.virtual_file_system,
            self.task,
            path,
            &mut buffer,
        )
        .await
        .unwrap();
        buffer
    }

    async fn launch(&self) -> task::JoinHandle<isize> {
        xila::executable::execute(
            self.standard.context,
            "/applications/executables/wasm",
            vec!["--developer-mode".into(), EXECUTABLE_PATH.into()],
            self.standard.duplicate().await.unwrap(),
            None,
        )
        .await
        .unwrap()
    }

    async fn launch_configured(&self, token: &[u8]) -> task::JoinHandle<isize> {
        self.configure(Some(token)).await;
        let guest = self.launch().await;
        wait_label(self.manager, "Living room").await;
        wait_refresh_finished(self.manager).await;
        guest
    }

    async fn open_settings(&self) {
        tap(self.manager, "\u{F013}").await;
        wait_label(self.manager, &text("settings.title")).await;
        wait_settings_ready(self.manager).await;
    }

    async fn finish_refresh(&self, request_prefix: &str) {
        self.server.wait_for_held_response(request_prefix).await;
        self.server.release_response();
        wait_refresh_finished(self.manager).await;
    }

    async fn open_area_list(&self) {
        self.open_settings().await;
        tap(self.manager, &text("settings.add_from_server")).await;
        wait_label(self.manager, &text("settings.picker_title")).await;
        wait_label(self.manager, "Living room (living_room)").await;
        wait_label(self.manager, &text("settings.without_area")).await;
        wait_no_label(self.manager, &text("settings.loading")).await;
    }
}

fn assert_state_requests(requests: &[Vec<u8>], token: &str) {
    let authorization = format!("\r\nAuthorization: Bearer {token}\r\n");
    for request in requests {
        let request = core::str::from_utf8(request).unwrap();
        assert!(request.starts_with(STATE_REQUEST), "{request}");
        assert!(request.contains(&authorization), "{request}");
    }
}

#[task::test]
async fn opens_settings_without_configuration() {
    let fixture = Fixture::new().await;
    let guest = fixture.launch().await;
    wait_label(fixture.manager, &text("settings.title")).await;
    wait_label(fixture.manager, &text("main.not_configured")).await;
    close_and_join(fixture.manager, guest).await;
}

#[task::test]
async fn cancelling_settings_without_token_shows_configured_cards() {
    let fixture = Fixture::new().await;
    let manager = fixture.manager;
    fixture.configure(None).await;
    let guest = fixture.launch().await;
    wait_label(manager, &text("settings.title")).await;
    wait_settings_ready(manager).await;
    tap(manager, &text("settings.cancel")).await;
    wait_no_label(manager, &text("settings.title")).await;
    wait_label(manager, "light.living_room").await;
    fixture.open_settings().await;
    close_and_join(manager, guest).await;
}

#[task::test]
async fn imports_token_and_displays_configured_entities() {
    let fixture = Fixture::with_files(&[
        ("/b.txt", b"two words\n"),
        ("/e.txt", b"\n"),
        ("/t.txt", b"imported-token\n"),
    ])
    .await;
    let manager = fixture.manager;
    fixture.configure(None).await;
    let guest = fixture.launch().await;
    wait_label(manager, &text("settings.title")).await;
    wait_settings_ready(manager).await;

    use file_browser::{Selection, select};

    let import_path = "/";
    let import = text("settings.import");
    tap(manager, &import).await;
    select(manager, import_path, Selection::Reject("/x.txt")).await;
    select(manager, "/x.txt", Selection::Cancel("/t.txt")).await;
    xila::task::sleep(Duration::from_millis(60)).await;
    wait_field_text(manager, &text("settings.token"), "").await;
    for (path, message) in [
        ("/b.txt", "errors.import_invalid"),
        ("/e.txt", "errors.import_empty"),
        ("/t.txt", "settings.imported"),
    ] {
        tap(manager, &import).await;
        select(manager, import_path, Selection::Confirm(path)).await;
        wait_label(manager, &text(message)).await;
    }
    // The imported token never goes into the field, so Show cannot reveal it.
    wait_field_text(manager, &text("settings.token"), "").await;
    tap(manager, &import).await;
    select(manager, import_path, Selection::Cancel("/b.txt")).await;
    xila::task::sleep(Duration::from_millis(60)).await;
    wait_field_text(manager, &text("settings.token"), "").await;
    assert_eq!(fixture.read_file("/t.txt").await, b"imported-token\n");

    tap(manager, &text("settings.save")).await;
    for label in [
        "Living room",
        "on",
        "Outdoor temperature",
        "21.5 °C",
        "Television",
        "Channel One - The News",
        "playing, 40 %",
        &text("errors.not_found"),
    ] {
        wait_label(manager, label).await;
    }
    wait_switch(manager, true).await;
    wait_refresh_finished(manager).await;
    assert_media_glyphs(manager).await;
    assert_eq!(fixture.read_file(TOKEN_PATH).await, b"imported-token");
    close_and_join(manager, guest).await;

    let requests = fixture.server.requests(4);
    assert_state_requests(&requests, "imported-token");
    for (request, path) in requests.iter().zip([
        "GET /api/states/light.living_room ",
        "GET /api/states/sensor.outdoor_temperature ",
        "GET /api/states/media_player.television ",
        "GET /api/states/light.missing ",
    ]) {
        let request = core::str::from_utf8(request).unwrap();
        assert!(request.starts_with(path), "{request}");
        assert!(request.contains("\r\nHost: homeassistant.local:8123\r\n"));
    }
}

#[task::test]
async fn toggle_calls_service_then_refreshes() {
    let fixture = Fixture::new().await;
    let manager = fixture.manager;
    let guest = fixture.launch_configured(b"imported-token").await;

    fixture.server.hold_next_response();
    tap_switch(manager).await;
    fixture.finish_refresh(SERVICE_REQUEST).await;
    close_and_join(manager, guest).await;

    let requests = fixture.server.requests(9);
    let post = core::str::from_utf8(&requests[4]).unwrap();
    assert!(
        post.starts_with("POST /api/services/light/toggle HTTP/1.1\r\n"),
        "{post}"
    );
    assert!(post.contains("\r\nAuthorization: Bearer imported-token\r\n"));
    assert!(
        post.ends_with("\r\n\r\n{\"entity_id\":\"light.living_room\"}"),
        "{post}"
    );
    assert!(requests[5].starts_with(b"GET /api/states/light.living_room "));
    assert!(requests[8].starts_with(b"GET /api/states/light.missing "));
}

#[task::test]
async fn failed_service_shows_error_after_refresh() {
    let fixture = Fixture::new().await;
    let manager = fixture.manager;
    fixture.server.state.lock().unwrap().fail_service_calls = true;
    let guest = fixture.launch_configured(b"imported-token").await;

    fixture.server.hold_next_response();
    tap_switch(manager).await;
    fixture.finish_refresh(SERVICE_REQUEST).await;
    wait_label(manager, &text("errors.http").replace("{status}", "500")).await;
    // The switch stays enabled, so that the user can try again.
    wait_switch(manager, true).await;
    close_and_join(manager, guest).await;
    fixture.server.requests(9);
}

#[task::test]
async fn saves_and_uses_token_typed_into_empty_field() {
    let fixture = Fixture::new().await;
    let manager = fixture.manager;
    fixture.configure(Some(b"")).await;
    let guest = fixture.launch().await;
    wait_label(manager, &text("settings.title")).await;
    wait_settings_ready(manager).await;
    wait_label(manager, &text("settings.hide")).await;
    wait_field_text(manager, &text("settings.token"), "").await;
    type_into(manager, &text("settings.token"), "typed-token").await;
    wait_field_text(manager, &text("settings.token"), "typed-token").await;
    tap(manager, &text("settings.save")).await;
    wait_label(manager, "Living room").await;
    wait_refresh_finished(manager).await;
    assert_eq!(fixture.read_file(TOKEN_PATH).await, b"typed-token");
    close_and_join(manager, guest).await;
    assert_state_requests(&fixture.server.requests(4), "typed-token");
}

#[task::test]
async fn signs_in_with_password_and_stores_only_the_refresh_token() {
    let fixture = Fixture::new().await;
    let manager = fixture.manager;
    fixture.configure(None).await;
    let guest = fixture.launch().await;
    wait_label(manager, &text("settings.title")).await;
    wait_settings_ready(manager).await;
    let password = text("settings.password");
    type_into(manager, &text("settings.user_name"), "olivia").await;
    type_into(manager, &password, "wrong").await;
    tap(manager, &text("settings.sign_in")).await;
    wait_label(manager, &text("errors.wrong_password")).await;
    // The password leaves the field after its use.
    wait_field_text(manager, &password, "").await;
    fixture.server.requests(2);

    // Save signs in first.
    type_into(manager, &password, "secret").await;
    tap(manager, &text("settings.save")).await;
    wait_label(manager, "Living room").await;
    wait_refresh_finished(manager).await;
    assert_eq!(fixture.read_file(TOKEN_PATH).await, b"refresh:5ec2e7");
    let configuration = fixture.read_file(CONFIGURATION_PATH).await;
    assert!(!String::from_utf8(configuration).unwrap().contains("secret"));
    close_and_join(manager, guest).await;

    let requests = fixture.server.requests(9);
    assert!(requests[4].starts_with(b"POST /auth/token "));
    // The access token of the sign-in serves the first refresh.
    assert_state_requests(&requests[5..], "access-token");
}

#[task::test]
async fn asks_for_the_code_of_the_second_factor() {
    let fixture = Fixture::new().await;
    let manager = fixture.manager;
    fixture.configure(None).await;
    let guest = fixture.launch().await;
    wait_label(manager, &text("settings.title")).await;
    wait_settings_ready(manager).await;
    type_into(manager, &text("settings.user_name"), "olivia").await;
    type_into(manager, &text("settings.password"), "factor").await;
    focus_button(manager, &text("settings.sign_in")).await;
    tap(manager, &text("settings.sign_in")).await;
    wait_label(manager, &text("settings.code_needed")).await;
    assert!(has_focus(manager, &text("settings.code")).await);
    // Save without the code asks for it and makes no request.
    tap(manager, &text("settings.save")).await;
    xila::task::sleep(Duration::from_millis(60)).await;
    wait_label(manager, &text("settings.code_needed")).await;
    fixture.server.requests(2);
    type_into(manager, &text("settings.code"), "123456").await;
    tap(manager, &text("settings.sign_in")).await;
    wait_label(manager, &text("settings.signed_in")).await;
    assert_token_not_shown(manager, "5ec2e7").await;
    // Nothing is stored before Save.
    tap(manager, &text("settings.cancel")).await;
    wait_no_label(manager, &text("settings.title")).await;
    close_and_join(manager, guest).await;
    fixture.server.requests(4);
}

#[task::test]
async fn a_sign_in_stays_with_its_server() {
    let fixture = Fixture::new().await;
    let manager = fixture.manager;
    fixture.configure(None).await;
    let guest = fixture.launch().await;
    wait_label(manager, &text("settings.title")).await;
    wait_settings_ready(manager).await;
    let sign_in = text("settings.sign_in");
    let url = text("settings.url");
    type_into(manager, &text("settings.user_name"), "olivia").await;
    type_into(manager, &text("settings.password"), "factor").await;
    tap(manager, &sign_in).await;
    wait_label(manager, &text("settings.code_needed")).await;
    // The code does not go to another server.
    type_into(manager, &url, "http://other.local").await;
    type_into(manager, &text("settings.code"), "123456").await;
    tap(manager, &sign_in).await;
    wait_label(manager, &text("errors.wrong_password")).await;
    fixture.server.requests(2);

    // Neither does the token of a complete sign-in.
    type_into(manager, &text("settings.password"), "secret").await;
    tap(manager, &sign_in).await;
    wait_label(manager, &text("settings.signed_in")).await;
    type_into(manager, &url, "http://third.local").await;
    tap(manager, &text("settings.save")).await;
    wait_label(manager, &text("errors.token_for_new_server")).await;
    // The fields for another sign-in show again.
    assert!(!is_hidden(manager, &sign_in).await);
    close_and_join(manager, guest).await;
    fixture.server.requests(5);
    assert_eq!(fixture.read_file(CONFIGURATION_PATH).await, CONFIGURATION);
}

/// With a refused token, only the reload button makes a new request.
async fn assert_refused(fixture: &Fixture, error: &str) {
    let manager = fixture.manager;
    let error = text(error);
    wait_label(manager, &error).await;
    wait_refresh_finished(manager).await;
    fixture.server.requests(1);
    tap_switch(manager).await;
    xila::task::sleep(Duration::from_millis(300)).await;
    wait_refresh_finished(manager).await;
    fixture.server.requests(1);

    fixture.server.hold_next_response();
    tap(manager, "\u{F021}").await;
    fixture.server.wait_for_held_response("").await;
    fixture.server.release_response();
    wait_refresh_finished(manager).await;
    wait_label(manager, &error).await;

    // The settings show the fields for another token.
    fixture.open_settings().await;
    wait_label(manager, &text("settings.hide")).await;
    wait_no_label(manager, &text("settings.token_set")).await;
    fixture.server.requests(2);
}

#[task::test]
async fn refused_refresh_token_waits_for_the_user() {
    let fixture = Fixture::new().await;
    fixture.server.set_token_answer(Some(TOKEN_ENDED));
    fixture.configure(Some(b"refresh:5ec2e7")).await;
    let guest = fixture.launch().await;
    assert_refused(&fixture, "errors.sign_in_ended").await;
    close_and_join(fixture.manager, guest).await;
}

#[task::test]
async fn refused_long_lived_token_waits_for_the_user() {
    let fixture = Fixture::new().await;
    fixture.configure(Some(b"bad-token\n")).await;
    let guest = fixture.launch().await;
    assert_refused(&fixture, "errors.unauthorized").await;

    // A corrected address with the same token makes a new request.
    let manager = fixture.manager;
    type_into(manager, &text("settings.url"), "http://other.local").await;
    type_into(manager, &text("settings.token"), "bad-token").await;
    tap(manager, &text("settings.save")).await;
    wait_no_label(manager, &text("settings.title")).await;
    wait_refresh_finished(manager).await;
    close_and_join(manager, guest).await;
    let requests = fixture.server.requests(3);
    let request = core::str::from_utf8(&requests[2]).unwrap();
    assert!(request.contains("\r\nHost: other.local\r\n"), "{request}");
}

/// The shortest refresh period is 10 seconds, so this test needs 21 seconds.
#[task::test]
async fn periodic_refresh_continues_after_a_fault_and_stops_at_a_refusal() {
    const PERIOD: Duration = Duration::from_millis(10_500);
    const STORED: &[u8] = b"refresh:5ec2e7";
    let fixture = Fixture::new().await;
    let manager = fixture.manager;
    fixture.configure(Some(STORED)).await;
    let configuration = String::from_utf8(CONFIGURATION.to_vec()).unwrap();
    let configuration = configuration.replace("86400", "10");
    fixture
        .write_file(CONFIGURATION_PATH, configuration.as_bytes())
        .await;
    fixture.server.set_token_answer(Some(BAD_GATEWAY));
    let guest = fixture.launch().await;
    let fault = text("errors.http").replace("{status}", "502");
    wait_label(manager, &fault).await;
    fixture.server.requests(1);

    fixture.server.set_token_answer(Some(TOKEN_ENDED));
    xila::task::sleep(PERIOD).await;
    wait_label(manager, &text("errors.sign_in_ended")).await;
    fixture.server.requests(2);
    xila::task::sleep(PERIOD).await;
    fixture.server.requests(2);
    assert_eq!(fixture.read_file(TOKEN_PATH).await, STORED);

    fixture.server.set_token_answer(None);
    tap(manager, "\u{F021}").await;
    wait_label(manager, "Living room").await;
    wait_refresh_finished(manager).await;
    close_and_join(manager, guest).await;
    assert_state_requests(&fixture.server.requests(7)[3..], "access-token");
}

#[task::test]
async fn ignores_toggle_during_refresh() {
    let fixture = Fixture::new().await;
    let manager = fixture.manager;
    fixture.configure(Some(b"test-token\n")).await;
    fixture.server.hold_next_response();
    let guest = fixture.launch().await;
    fixture.server.wait_for_held_response(STATE_REQUEST).await;
    tap_switch(manager).await;
    fixture.server.release_response();
    wait_label(manager, "Living room").await;
    wait_refresh_finished(manager).await;

    close_and_join(manager, guest).await;
    assert_state_requests(&fixture.server.requests(4), "test-token");
}

#[task::test]
async fn closes_during_refresh() {
    let fixture = Fixture::new().await;
    let manager = fixture.manager;
    let guest = fixture.launch_configured(b"test-token\n").await;
    fixture.server.hold_next_response();
    tap(manager, "\u{F021}").await;
    fixture.server.wait_for_held_response(STATE_REQUEST).await;
    send_close(manager).await;
    fixture.server.release_response();
    wait_join(manager, guest).await;
}

#[task::test]
async fn replaces_saved_token_without_showing_it() {
    let fixture = Fixture::new().await;
    let manager = fixture.manager;
    let guest = fixture.launch_configured(b"test-token\n").await;
    let requests = fixture.server.requests(4);
    let request = core::str::from_utf8(&requests[0]).unwrap();
    assert!(request.contains("\r\nAuthorization: Bearer test-token\r\n"));

    fixture.open_settings().await;
    let token = text("settings.token");
    assert_token_not_shown(manager, "test-token").await;
    tap(manager, &text("settings.replace")).await;
    wait_label(manager, &text("settings.hide")).await;
    wait_field_text(manager, &token, "").await;
    type_into(manager, &token, "hacked").await;
    wait_field_text(manager, &token, "hacked").await;
    assert_eq!(field_max_length(manager, &token).await, 512);

    type_into(manager, &token, "a*b").await;
    wait_field_text(manager, &token, "a*b").await;
    assert_eq!(field_max_length(manager, &token).await, 512);

    fixture.server.hold_next_response();
    tap(manager, &text("settings.save")).await;
    fixture.finish_refresh(STATE_REQUEST).await;
    wait_label(manager, "Living room").await;
    assert_eq!(fixture.read_file(TOKEN_PATH).await, b"a*b");
    close_and_join(manager, guest).await;
    assert_state_requests(&fixture.server.requests(8)[4..], "a*b");
}

#[task::test]
async fn cancelling_token_edit_keeps_saved_token() {
    let fixture = Fixture::new().await;
    let manager = fixture.manager;
    let guest = fixture.launch_configured(b"a*b").await;

    fixture.open_settings().await;
    let token = text("settings.token");
    assert_token_not_shown(manager, "a*b").await;
    tap(manager, &text("settings.replace")).await;
    wait_label(manager, &text("settings.hide")).await;
    wait_field_text(manager, &token, "").await;
    type_into(manager, &token, "zzz").await;
    wait_field_text(manager, &token, "zzz").await;
    tap(manager, &text("settings.cancel")).await;
    wait_no_label(manager, &text("settings.title")).await;
    wait_label(manager, "Living room").await;
    assert_eq!(fixture.read_file(TOKEN_PATH).await, b"a*b");
    close_and_join(manager, guest).await;

    for request in fixture.server.requests(4) {
        let request = core::str::from_utf8(&request).unwrap();
        assert!(!request.contains("Bearer zzz"), "{request}");
    }
}

#[task::test]
async fn saved_token_is_not_sent_to_another_server() {
    let fixture = Fixture::with_files(&[("/t.txt", b"saved-token\n")]).await;
    let manager = fixture.manager;
    let guest = fixture.launch_configured(b"saved-token").await;
    let url = text("settings.url");
    let refused = text("errors.token_for_new_server");

    fixture.open_settings().await;
    type_into(manager, &url, "http://other.local").await;
    tap(manager, &text("settings.save")).await;
    wait_label(manager, &refused).await;
    tap(manager, &text("settings.cancel")).await;
    wait_no_label(manager, &text("settings.title")).await;

    // A file that holds the saved token is not a new input either.
    fixture.open_settings().await;
    type_into(manager, &url, "http://other.local").await;
    tap(manager, &text("settings.import")).await;
    file_browser::select(manager, "/", file_browser::Selection::Confirm("/t.txt")).await;
    wait_label(manager, &text("settings.imported")).await;
    tap(manager, &text("settings.add_from_server")).await;
    wait_label(manager, &refused).await;
    wait_settings_ready(manager).await;
    fixture.server.requests(4);
    assert_eq!(fixture.read_file(CONFIGURATION_PATH).await, CONFIGURATION);

    // The settings show the empty field after the error.
    wait_label(manager, &text("settings.hide")).await;
    type_into(manager, &text("settings.token"), "other-token").await;
    tap(manager, &text("settings.save")).await;
    // The hidden cards hold their names, so wait for the settings to close.
    wait_no_label(manager, &text("settings.title")).await;
    wait_refresh_finished(manager).await;
    assert_eq!(fixture.read_file(TOKEN_PATH).await, b"other-token");
    close_and_join(manager, guest).await;

    let requests = fixture.server.requests(8);
    assert_state_requests(&requests[4..], "other-token");
    let request = core::str::from_utf8(&requests[4]).unwrap();
    assert!(request.contains("\r\nHost: other.local\r\n"), "{request}");
}

#[task::test]
async fn deletes_saved_token_on_save() {
    let fixture = Fixture::new().await;
    let manager = fixture.manager;
    let guest = fixture.launch_configured(b"saved-token").await;

    fixture.open_settings().await;
    tap(manager, &text("settings.delete")).await;
    wait_label(manager, &text("settings.token_deleted_on_save")).await;
    tap(manager, &text("settings.cancel")).await;
    wait_no_label(manager, &text("settings.title")).await;
    assert_eq!(fixture.read_file(TOKEN_PATH).await, b"saved-token");

    fixture.open_settings().await;
    tap(manager, &text("settings.delete")).await;
    wait_label(manager, &text("settings.token_deleted_on_save")).await;
    tap(manager, &text("settings.save")).await;
    wait_no_label(manager, &text("settings.title")).await;
    let mut buffer = Vec::new();
    xila::virtual_file_system::File::read_from_path(
        fixture.standard.context.virtual_file_system,
        fixture.task,
        TOKEN_PATH,
        &mut buffer,
    )
    .await
    .expect_err("the token file is deleted");
    close_and_join(manager, guest).await;
    fixture.server.requests(4);
}

#[task::test]
async fn adds_entity_from_area_picker() {
    let fixture = Fixture::new().await;
    let manager = fixture.manager;
    let guest = fixture.launch_configured(b"a*b").await;

    fixture.open_area_list().await;
    let requests = fixture.server.requests(5);
    let template = core::str::from_utf8(&requests[4]).unwrap();
    assert!(
        template.starts_with("POST /api/template HTTP/1.1\r\n"),
        "{template}"
    );
    assert!(template.contains("\r\nAuthorization: Bearer a*b\r\n"));
    assert!(template.contains("{% for area in areas() %}"), "{template}");

    tap(manager, "Living room (living_room)").await;
    wait_label(manager, "Pump (switch.pump)").await;
    wait_no_label(manager, &text("settings.loading")).await;
    let requests = fixture.server.requests(6);
    let template = core::str::from_utf8(&requests[5]).unwrap();
    assert!(
        template.contains("area_entities('living_room')"),
        "{template}"
    );
    assert!(template.contains("\r\nAuthorization: Bearer a*b\r\n"));

    set_switch(manager, "Pump (switch.pump)", true).await;
    tap(manager, &text("settings.back")).await;
    wait_label(manager, "switch.pump").await;
    tap(manager, &text("settings.save")).await;
    wait_label(manager, "Garden pump").await;
    wait_refresh_finished(manager).await;
    close_and_join(manager, guest).await;

    let requests = fixture.server.requests(11);
    assert_state_requests(&requests[6..], "a*b");
    assert!(requests[10].starts_with(b"GET /api/states/switch.pump "));
}

#[task::test]
async fn unauthorized_entity_list_shows_error_in_picker() {
    let fixture = Fixture::new().await;
    let manager = fixture.manager;
    let guest = fixture.launch_configured(b"area-token\n").await;

    fixture.open_area_list().await;
    tap(manager, "Living room (living_room)").await;
    wait_label(manager, &text("errors.admin_needed")).await;
    wait_label(manager, &text("settings.picker_title")).await;
    close_and_join(manager, guest).await;
    fixture.server.requests(6);
}

#[task::test]
async fn unauthorized_area_list_returns_to_settings_with_error() {
    let fixture = Fixture::new().await;
    let manager = fixture.manager;
    let guest = fixture.launch_configured(b"user-token\n").await;

    fixture.open_settings().await;
    tap(manager, &text("settings.add_from_server")).await;
    wait_label(manager, &text("errors.admin_needed")).await;
    wait_no_label(manager, &text("settings.picker_title")).await;
    close_and_join(manager, guest).await;

    let requests = fixture.server.requests(5);
    let template = core::str::from_utf8(&requests[4]).unwrap();
    assert!(
        template.starts_with("POST /api/template HTTP/1.1\r\n"),
        "{template}"
    );
    assert!(template.contains("\r\nAuthorization: Bearer user-token\r\n"));
}

#[task::test]
async fn closes_during_picker_call() {
    let fixture = Fixture::new().await;
    let manager = fixture.manager;
    let guest = fixture.launch_configured(b"test-token\n").await;

    fixture.open_settings().await;
    fixture.server.hold_next_response();
    tap(manager, &text("settings.add_from_server")).await;
    fixture
        .server
        .wait_for_held_response(TEMPLATE_REQUEST)
        .await;
    send_close(manager).await;
    fixture.server.release_response();
    wait_join(manager, guest).await;
}

/// Whether the button with `caption` is hidden.
async fn is_hidden(manager: &Manager, caption: &str) -> bool {
    let root = manager
        .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
        .await
        .unwrap() as *mut lvgl::lv_obj_t;
    let _lock = manager.synchronous_lock();
    unsafe {
        let button = find_button(root, caption);
        assert!(!button.is_null(), "no button with caption {caption:?}");
        lvgl::lv_obj_has_flag(button, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN)
    }
}

#[task::test]
async fn controls_a_thermostat_and_a_cover() {
    const MINUS: &str = "\u{F068}";
    const PLUS: &str = "\u{F067}";
    let fixture = Fixture::new().await;
    let manager = fixture.manager;
    fixture.configure(Some(b"test-token")).await;
    fixture
        .write_file(
            CONFIGURATION_PATH,
            br#"{"url": "http://homeassistant.local:8123", "refresh_seconds": 86400,
                "entities": ["climate.living_room", "cover.garage"]}"#,
        )
        .await;
    let guest = fixture.launch().await;
    wait_label(manager, "Thermostat").await;
    wait_refresh_finished(manager).await;
    let present = text("climate.current")
        .replace("{temperature}", "20.1°")
        .replace("{state}", "heat");
    wait_label(manager, &present).await;
    wait_label(manager, "21.5°").await;
    wait_label(manager, "closed").await;
    // The cover cannot stop.
    assert!(is_hidden(manager, "\u{F04D}").await);
    assert!(!is_hidden(manager, "\u{F077}").await);

    // Three fast taps make one request, with the last value.
    for _ in 0..3 {
        tap(manager, PLUS).await;
    }
    wait_label(manager, "23°").await;
    fixture.server.requests(2);
    tap(manager, MINUS).await;
    wait_label(manager, "22.5°").await;
    // The answer of the server replaces the chosen value after the send.
    wait_label(manager, "21.5°").await;
    wait_refresh_finished(manager).await;
    let requests = fixture.server.requests(5);
    let post = core::str::from_utf8(&requests[2]).unwrap();
    assert!(
        post.starts_with("POST /api/services/climate/set_temperature HTTP/1.1\r\n"),
        "{post}"
    );
    assert!(
        post.ends_with("\r\n\r\n{\"entity_id\":\"climate.living_room\",\"temperature\":22.5}"),
        "{post}"
    );

    fixture.server.hold_next_response();
    tap(manager, "\u{F078}").await;
    fixture
        .finish_refresh("POST /api/services/cover/close_cover ")
        .await;
    close_and_join(manager, guest).await;
    let requests = fixture.server.requests(8);
    let post = core::str::from_utf8(&requests[5]).unwrap();
    assert!(
        post.ends_with("\r\n\r\n{\"entity_id\":\"cover.garage\"}"),
        "{post}"
    );
}
