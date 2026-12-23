use alloc::{
    boxed::Box,
    ffi::CString,
    string::{String, ToString},
};
pub(crate) use core::ffi::CStr;
use shell_authentication::LoginError;
use xila::authentication;
use xila::graphics::{
    self, EventKind, OwnedWindow, color::Color, fonts, logo::Logo, lvgl, page, theme,
};
use xila::internationalization::t;
use xila::users::UserIdentifier;

use crate::error::{Error, Result};
#[cfg(feature = "first-boot-assistant")]
use settings::FirstBootAssistant;
#[cfg(feature = "first-boot-assistant")]
use xila::log;
#[cfg(feature = "first-boot-assistant")]
use xila::users::names::SUDO_GROUP_IDENTIFIER;

/// The smallest display height with the logo over the form, in
/// density-independent pixels.
const LOGO_DISPLAY_HEIGHT: i32 = 340;
/// The side of the logo in density-independent pixels.
const LOGO_SIZE: i32 = 64;

/// Overwrite every byte of the allocation of `text` with zeros and empty it.
fn wipe(text: &mut String) {
    // SAFETY: the buffer is emptied below, and an empty buffer is valid UTF-8.
    let bytes = unsafe { text.as_mut_vec() };
    let pointer = bytes.as_mut_ptr();
    for offset in 0..bytes.capacity() {
        // SAFETY: `offset` is within the allocation. Volatile writes are not
        // optimized away.
        unsafe { core::ptr::write_volatile(pointer.add(offset), 0) };
    }
    bytes.clear();
}

/// Center the card in the form only while it fits.
///
/// LVGL centers a card that is too high partly above the window, where no
/// scroll reaches it, for example while the on-screen keyboard is open.
unsafe extern "C" fn place_card(event: *mut lvgl::lv_event_t) {
    // SAFETY: LVGL calls this with a live form, under the graphics lock.
    unsafe {
        let form = lvgl::lv_event_get_current_target_obj(event);
        let card = lvgl::lv_obj_get_child(form, 0);
        if card.is_null() {
            return;
        }
        let place = if lvgl::lv_obj_get_height(card) > lvgl::lv_obj_get_content_height(form) {
            lvgl::lv_flex_align_t_LV_FLEX_ALIGN_START
        } else {
            lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER
        };
        // A style change starts a new layout, which sends this event again.
        if lvgl::lv_obj_get_style_flex_main_place(form, lvgl::LV_PART_MAIN) != place {
            lvgl::lv_obj_set_style_flex_main_place(form, place, lvgl::LV_STATE_DEFAULT);
        }
    }
}

pub(crate) struct LoginWidgets {
    user_name_text_area: *mut lvgl::lv_obj_t,
    password_text_area: *mut lvgl::lv_obj_t,
    confirmation_text_area: *mut lvgl::lv_obj_t,
    button: *mut lvgl::lv_obj_t,
    button_label: *mut lvgl::lv_obj_t,
    error_label: *mut lvgl::lv_obj_t,
}

pub struct Login {
    context: &'static xila::executable::ExecutableContext,
    graphics_manager: &'static graphics::Manager,
    window: OwnedWindow,
    user_name_text_area: *mut lvgl::lv_obj_t,
    password_text_area: *mut lvgl::lv_obj_t,
    /// Shown only while the user sets a first password.
    confirmation_text_area: *mut lvgl::lv_obj_t,
    button: *mut lvgl::lv_obj_t,
    button_label: *mut lvgl::lv_obj_t,
    error_label: *mut lvgl::lv_obj_t,
    /// The account in the user name field has no password: the password
    /// field takes the new password, and no session starts until it is set.
    setting_first_password: bool,
    /// The device has no account and this form creates the first one.
    creating_first_account: bool,
    /// The heading of the first account form, or null.
    heading: *mut lvgl::lv_obj_t,
    user: Option<UserIdentifier>,
    /// The form opens the locked session of this account.
    #[cfg(feature = "session-lock")]
    locked_user: Option<UserIdentifier>,
    /// The first boot assistant and the new account that logs in when it
    /// closes.
    #[cfg(feature = "first-boot-assistant")]
    assistant: Option<(Box<FirstBootAssistant>, UserIdentifier)>,
}

/// A copy of the form. The text areas can change while the graphics lock is
/// released.
struct Fields {
    user_name: String,
    password: String,
    confirmation: String,
}

impl Drop for Fields {
    fn drop(&mut self) {
        wipe(&mut self.password);
        wipe(&mut self.confirmation);
    }
}

impl Login {
    pub async fn new(context: &'static xila::executable::ExecutableContext) -> Result<Self> {
        let graphics_manager = graphics::ffi_manager();
        Self::new_with(context, graphics_manager, |window, guard| {
            Self::build_widgets(window, guard)
        })
        .await
    }

    pub(crate) async fn new_with(
        context: &'static xila::executable::ExecutableContext,
        graphics_manager: &'static graphics::Manager,
        build: impl FnOnce(&mut OwnedWindow, &mut graphics::GraphicsGuard<'_>) -> Result<LoginWidgets>,
    ) -> Result<Self> {
        // - Check for accounts before the lock: no await runs under it
        let task = context.task_manager.get_current_task_identifier().await;
        let authentication_context = authentication::Context {
            virtual_file_system: context.virtual_file_system,
            task_manager: context.task_manager,
            users_manager: context.users_manager,
            task,
        };
        let creating_first_account = !authentication::has_accounts(&authentication_context)
            .await
            .map_err(Error::AuthenticationFailed)?;

        // - Lock the graphics
        let mut guard = graphics_manager.lock().await;
        let mut login = Self::create(context, graphics_manager, &mut guard, build)?;
        if creating_first_account {
            login.start_first_account();
        }
        Ok(login)
    }

    /// Create the form in a new window.
    fn create(
        context: &'static xila::executable::ExecutableContext,
        graphics_manager: &'static graphics::Manager,
        guard: &mut graphics::GraphicsGuard<'_>,
        build: impl FnOnce(&mut OwnedWindow, &mut graphics::GraphicsGuard<'_>) -> Result<LoginWidgets>,
    ) -> Result<Self> {
        // - Create a window in a session
        let mut window = guard.with_lvgl(|lvgl| graphics_manager.create_window(lvgl))??;

        let widgets = match build(&mut window, guard) {
            Ok(widgets) => widgets,
            Err(error) => {
                // Delete the window in the current session instead of letting
                // `OwnedWindow::drop` queue it behind the held lock.
                let _ = guard.with_lvgl(|lvgl| window.delete(lvgl));
                return Err(error);
            }
        };

        Ok(Login {
            context,
            graphics_manager,
            window,
            user_name_text_area: widgets.user_name_text_area,
            password_text_area: widgets.password_text_area,
            confirmation_text_area: widgets.confirmation_text_area,
            button: widgets.button,
            button_label: widgets.button_label,
            error_label: widgets.error_label,
            setting_first_password: false,
            creating_first_account: false,
            heading: core::ptr::null_mut(),
            user: None,
            #[cfg(feature = "session-lock")]
            locked_user: None,
            #[cfg(feature = "first-boot-assistant")]
            assistant: None,
        })
    }

    /// Create the form that opens the locked session of `user`. It accepts
    /// only the password of this account.
    #[cfg(feature = "session-lock")]
    pub(crate) fn for_locked_session(
        context: &'static xila::executable::ExecutableContext,
        graphics_manager: &'static graphics::Manager,
        guard: &mut graphics::GraphicsGuard<'_>,
        user: UserIdentifier,
    ) -> Result<Self> {
        let mut login = Self::create(context, graphics_manager, guard, Self::build_widgets)?;
        login.locked_user = Some(user);
        let name = context
            .users_manager
            .get_user_name(user)
            .unwrap_or_default();
        let name = CString::new(name).unwrap_or_default();
        // SAFETY: the guard holds the lock and the widgets are live. LVGL
        // copies the texts.
        unsafe {
            // The name is information: the check does not read this field.
            lvgl::lv_textarea_set_text(login.user_name_text_area, name.as_ptr());
            lvgl::lv_obj_add_state(
                login.user_name_text_area,
                lvgl::lv_state_t_LV_STATE_DISABLED,
            );
            lvgl::lv_group_remove_obj(login.user_name_text_area);
            lvgl::lv_label_set_text(login.button_label, t!(c"login.actions.unlock").as_ptr());
        }
        Ok(login)
    }

    #[cfg(feature = "session-lock")]
    pub(crate) fn window_object(&self) -> *mut lvgl::lv_obj_t {
        self.window.as_object()
    }

    /// Empty the password field. The caller must not hold the graphics lock.
    #[cfg(feature = "session-lock")]
    pub(crate) async fn clear_password(&self) {
        let _guard = self.graphics_manager.lock().await;
        // SAFETY: the text area is live and the guard holds the lock.
        unsafe { lvgl::lv_textarea_set_text(self.password_text_area, c"".as_ptr()) };
    }

    /// Give the keypad focus to the password. The caller holds the graphics
    /// lock.
    #[cfg(feature = "session-lock")]
    pub(crate) fn focus_password(&self) {
        // SAFETY: the text area is live and the caller holds the lock.
        unsafe { lvgl::lv_group_focus_obj(self.password_text_area) };
    }

    fn build_widgets(
        window: &mut OwnedWindow,
        _guard: &mut graphics::GraphicsGuard<'_>,
    ) -> Result<LoginWidgets> {
        // One centered card: logo, the two fields, the error line and the
        // primary action. Small displays drop the logo to keep the form on
        // screen.
        let card = unsafe {
            let root = window.as_object_mutable();
            lvgl::lv_obj_update_layout(root);
            // Without the logo, the form fits on a small display.
            let compact = page::size().1 < LOGO_DISPLAY_HEIGHT;
            lvgl::lv_obj_set_style_pad_all(
                root,
                page::pixels(page::MARGIN),
                lvgl::LV_STATE_DEFAULT,
            );
            lvgl::lv_obj_set_flex_flow(root, lvgl::LV_FLEX_COLUMN);
            lvgl::lv_obj_set_flex_align(
                root,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
            );
            // The window or the card can change its height.
            for code in [
                lvgl::lv_event_code_t_LV_EVENT_SIZE_CHANGED,
                lvgl::lv_event_code_t_LV_EVENT_CHILD_CHANGED,
            ] {
                lvgl::lv_obj_add_event_cb(root, Some(place_card), code, core::ptr::null_mut());
            }

            let card = lvgl::lv_obj_create(root);
            if card.is_null() {
                return Err(Error::FailedToCreateObject);
            }
            theme::set_surface(card, theme::Surface::Card);
            lvgl::lv_obj_set_size(card, lvgl::lv_pct(100), lvgl::LV_SIZE_CONTENT);
            lvgl::lv_obj_set_style_max_width(
                card,
                page::pixels(page::FORM_WIDTH),
                lvgl::LV_STATE_DEFAULT,
            );
            lvgl::lv_obj_set_flex_flow(card, lvgl::LV_FLEX_COLUMN);
            lvgl::lv_obj_set_flex_align(
                card,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_START,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
            );
            lvgl::lv_obj_set_style_pad_all(
                card,
                page::pixels(page::MARGIN),
                lvgl::LV_STATE_DEFAULT,
            );
            lvgl::lv_obj_set_style_pad_row(card, page::pixels(page::GAP), lvgl::LV_STATE_DEFAULT);
            lvgl::lv_obj_remove_flag(card, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_SCROLLABLE);

            if !compact {
                // The logo scales by whole factors: take the nearest one.
                let base = i32::from(Logo::BASE_SIZE.get_x());
                let factor = (page::pixels(LOGO_SIZE) + base / 2) / base;
                let logo = Logo::new(card, factor.clamp(1, 255) as u8, Color::WHITE)?;
                logo.follow_palette_color(theme::PaletteColor::Foreground);
                lvgl::lv_obj_set_style_margin_bottom(
                    logo.get_inner_object(),
                    page::pixels(page::GAP),
                    lvgl::LV_STATE_DEFAULT,
                );
                // The card owns the widget tree from here on.
                core::mem::forget(logo);
            }

            card
        };

        let user_name_text_area = unsafe {
            // - Create a text area for the user name
            let user_name_text_area = lvgl::lv_textarea_create(card);
            if user_name_text_area.is_null() {
                return Err(Error::FailedToCreateObject);
            }

            lvgl::lv_textarea_set_placeholder_text(
                user_name_text_area,
                t!(c"login.fields.username").as_ptr(),
            );
            lvgl::lv_textarea_set_one_line(user_name_text_area, true);
            lvgl::lv_obj_set_width(user_name_text_area, lvgl::lv_pct(100));

            user_name_text_area
        };

        let password_text_area = unsafe {
            // - Create a text area for the password
            let password_text_area = lvgl::lv_textarea_create(card);
            if password_text_area.is_null() {
                return Err(Error::FailedToCreateObject);
            }

            lvgl::lv_textarea_set_placeholder_text(
                password_text_area,
                t!(c"login.fields.password").as_ptr(),
            );
            lvgl::lv_textarea_set_one_line(password_text_area, true);
            lvgl::lv_textarea_set_password_mode(password_text_area, true);
            lvgl::lv_obj_set_width(password_text_area, lvgl::lv_pct(100));

            password_text_area
        };

        // Hidden until an account without a password must set one.
        let confirmation_text_area = unsafe {
            let confirmation_text_area = lvgl::lv_textarea_create(card);
            if confirmation_text_area.is_null() {
                return Err(Error::FailedToCreateObject);
            }

            lvgl::lv_textarea_set_placeholder_text(
                confirmation_text_area,
                t!(c"login.fields.confirm_password").as_ptr(),
            );
            lvgl::lv_textarea_set_one_line(confirmation_text_area, true);
            lvgl::lv_textarea_set_password_mode(confirmation_text_area, true);
            lvgl::lv_obj_set_width(confirmation_text_area, lvgl::lv_pct(100));
            lvgl::lv_obj_add_flag(
                confirmation_text_area,
                lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN,
            );

            confirmation_text_area
        };

        let (button, button_label) = unsafe {
            let button = lvgl::lv_button_create(card);
            if button.is_null() {
                return Err(Error::FailedToCreateObject);
            }
            lvgl::lv_obj_set_width(button, lvgl::lv_pct(100));

            let label = lvgl::lv_label_create(button);
            if label.is_null() {
                return Err(Error::FailedToCreateObject);
            }

            lvgl::lv_label_set_text(label, t!(c"login.actions.submit").as_ptr());
            // A long text wraps in a narrow card.
            lvgl::lv_obj_set_width(label, lvgl::lv_pct(100));
            lvgl::lv_obj_set_style_text_align(
                label,
                lvgl::lv_text_align_t_LV_TEXT_ALIGN_CENTER,
                lvgl::LV_STATE_DEFAULT,
            );
            lvgl::lv_obj_center(label);

            (button, label)
        };

        // Hidden until there is something to report, so the card does not
        // keep an empty line.
        let error_label = unsafe {
            let error_label = lvgl::lv_label_create(card);
            if error_label.is_null() {
                return Err(Error::FailedToCreateObject);
            }

            lvgl::lv_label_set_text(error_label, c"".as_ptr());
            lvgl::lv_obj_set_width(error_label, lvgl::lv_pct(100));
            lvgl::lv_label_set_long_mode(
                error_label,
                lvgl::lv_label_long_mode_t_LV_LABEL_LONG_MODE_WRAP,
            );
            lvgl::lv_obj_set_style_text_font(
                error_label,
                fonts::get_font_small(),
                lvgl::LV_STATE_DEFAULT,
            );
            lvgl::lv_theme_shadcn_set_error(error_label, true);
            lvgl::lv_obj_add_flag(error_label, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN);

            error_label
        };

        Ok(LoginWidgets {
            user_name_text_area,
            password_text_area,
            confirmation_text_area,
            button,
            button_label,
            error_label,
        })
    }

    pub fn print_error(&mut self, error: &Error) {
        self.show_message(&error.to_string(), true);
    }

    fn show_message(&mut self, message: &str, is_error: bool) {
        // The message needs its own terminator before LVGL copies it.
        let message = CString::new(message).unwrap_or_default();

        unsafe {
            lvgl::lv_label_set_text(self.error_label, message.as_ptr());
            lvgl::lv_theme_shadcn_set_error(self.error_label, is_error);
            lvgl::lv_obj_remove_flag(self.error_label, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN);
        }
    }

    /// Whether the form sets a new password and the text of the password field
    /// is short. An existing password never gives a warning.
    fn new_password_is_short(&self) -> bool {
        if !self.creating_first_account && !self.setting_first_password {
            return false;
        }
        // SAFETY: the text area is live while the login window exists.
        let password = unsafe {
            core::ffi::CStr::from_ptr(lvgl::lv_textarea_get_text(self.password_text_area))
        };
        password.to_str().is_ok_and(|password| {
            !password.is_empty() && shell_authentication::is_short_password(password)
        })
    }

    /// Remove the last error. While a new password is short, the label shows
    /// the warning instead. While a first password is set, it shows the
    /// instruction again.
    pub fn clear_error(&mut self) {
        if self.new_password_is_short() {
            // A warning only. It is shown while the user types, because the
            // session starts as soon as the password is accepted.
            self.show_message(t!("login.warnings.short_password"), false);
            // The on-screen keyboard can cover the end of the form.
            // SAFETY: the label is live while the login window exists.
            unsafe { lvgl::lv_obj_scroll_to_view_recursive(self.error_label, false) };
            return;
        } else if self.setting_first_password {
            self.show_message(&authentication::Error::PasswordNotSet.to_string(), false);
            return;
        }
        unsafe {
            lvgl::lv_label_set_text(self.error_label, c"".as_ptr());
            lvgl::lv_obj_add_flag(self.error_label, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN);
        }
    }

    /// Fill the user name, password and confirmation fields. The caller must
    /// not hold the graphics lock.
    #[cfg(test)]
    pub(crate) async fn set_fields(
        &mut self,
        user_name: &CStr,
        password: &CStr,
        confirmation: &CStr,
    ) {
        let _guard = self.graphics_manager.lock().await;
        unsafe {
            lvgl::lv_textarea_set_text(self.user_name_text_area, user_name.as_ptr());
            lvgl::lv_textarea_set_text(self.password_text_area, password.as_ptr());
            lvgl::lv_textarea_set_text(self.confirmation_text_area, confirmation.as_ptr());
        }
    }

    /// The message under the form, if one is shown. The caller must not hold
    /// the graphics lock.
    #[cfg(test)]
    pub(crate) async fn shown_message(&mut self) -> Option<String> {
        let _guard = self.graphics_manager.lock().await;
        // SAFETY: the label is live while the login window exists.
        unsafe {
            if lvgl::lv_obj_has_flag(self.error_label, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN) {
                return None;
            }
            core::ffi::CStr::from_ptr(lvgl::lv_label_get_text(self.error_label))
                .to_str()
                .ok()
                .map(String::from)
        }
    }

    /// Click the submit button. The caller must not hold the graphics lock.
    #[cfg(test)]
    pub(crate) async fn click_submit(&mut self) {
        let _guard = self.graphics_manager.lock().await;
        unsafe {
            lvgl::lv_obj_send_event(
                self.button,
                lvgl::lv_event_code_t_LV_EVENT_CLICKED,
                core::ptr::null_mut(),
            );
        }
    }

    /// Whether the form creates the first account of the device.
    #[cfg(test)]
    pub(crate) fn is_creating_first_account(&self) -> bool {
        self.creating_first_account
    }

    /// Whether the login asks for the first password of the account.
    #[cfg(test)]
    pub(crate) fn is_setting_first_password(&self) -> bool {
        self.setting_first_password
    }

    /// Ask for a new password and its confirmation in place of the password.
    fn start_first_password(&mut self) {
        self.setting_first_password = true;
        unsafe {
            lvgl::lv_textarea_set_text(self.password_text_area, c"".as_ptr());
            lvgl::lv_textarea_set_placeholder_text(
                self.password_text_area,
                t!(c"login.fields.new_password").as_ptr(),
            );
            lvgl::lv_textarea_set_text(self.confirmation_text_area, c"".as_ptr());
            lvgl::lv_obj_remove_flag(
                self.confirmation_text_area,
                lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN,
            );
            lvgl::lv_label_set_text(
                self.button_label,
                t!(c"login.actions.set_password").as_ptr(),
            );
        }
        self.clear_error();
    }

    fn start_first_account(&mut self) {
        self.creating_first_account = true;
        unsafe {
            lvgl::lv_textarea_set_placeholder_text(
                self.password_text_area,
                t!(c"login.fields.new_password").as_ptr(),
            );
            lvgl::lv_obj_remove_flag(
                self.confirmation_text_area,
                lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN,
            );
            lvgl::lv_label_set_text(
                self.button_label,
                t!(c"login.actions.create_account").as_ptr(),
            );
            // The title is over the fields. Without memory, the form has none.
            let card = lvgl::lv_obj_get_parent(self.user_name_text_area);
            let title = lvgl::lv_label_create(card);
            if !title.is_null() {
                lvgl::lv_label_set_text(title, t!(c"login.title").as_ptr());
                lvgl::lv_obj_set_style_text_font(
                    title,
                    fonts::get_font_large(),
                    lvgl::LV_STATE_DEFAULT,
                );
                // A narrow card wraps the title.
                lvgl::lv_obj_set_width(title, lvgl::lv_pct(100));
                lvgl::lv_obj_set_style_text_align(
                    title,
                    lvgl::lv_text_align_t_LV_TEXT_ALIGN_CENTER,
                    lvgl::LV_STATE_DEFAULT,
                );
                lvgl::lv_obj_move_to_index(title, lvgl::lv_obj_get_index(self.user_name_text_area));
                self.heading = title;
            }
        }
        self.clear_error();
    }

    /// Go back to the normal login, for example when the user name changes.
    fn stop_first_password(&mut self) {
        self.setting_first_password = false;
        unsafe {
            lvgl::lv_textarea_set_text(self.password_text_area, c"".as_ptr());
            lvgl::lv_textarea_set_placeholder_text(
                self.password_text_area,
                t!(c"login.fields.password").as_ptr(),
            );
            lvgl::lv_textarea_set_text(self.confirmation_text_area, c"".as_ptr());
            lvgl::lv_obj_add_flag(
                self.confirmation_text_area,
                lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN,
            );
            lvgl::lv_label_set_text(self.button_label, t!(c"login.actions.submit").as_ptr());
        }
        self.clear_error();
    }

    fn stop_first_account(&mut self) {
        self.creating_first_account = false;
        unsafe {
            if !self.heading.is_null() {
                lvgl::lv_obj_delete(self.heading);
                self.heading = core::ptr::null_mut();
            }
            lvgl::lv_textarea_set_text(self.password_text_area, c"".as_ptr());
            lvgl::lv_textarea_set_placeholder_text(
                self.password_text_area,
                t!(c"login.fields.password").as_ptr(),
            );
            lvgl::lv_textarea_set_text(self.confirmation_text_area, c"".as_ptr());
            lvgl::lv_obj_add_flag(
                self.confirmation_text_area,
                lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN,
            );
            lvgl::lv_label_set_text(self.button_label, t!(c"login.actions.submit").as_ptr());
        }
        self.clear_error();
    }

    /// Copy the form. The caller holds the graphics lock.
    fn read_fields(&self) -> Result<Fields> {
        let read = |text_area| -> Result<String> {
            // SAFETY: the text area is live and the caller holds the lock.
            let text = unsafe { CStr::from_ptr(lvgl::lv_textarea_get_text(text_area)) };
            Ok(String::from(text.to_str().map_err(Error::InvalidUtf8)?))
        };
        let mut fields = Fields {
            user_name: read(self.user_name_text_area)?,
            password: String::new(),
            confirmation: String::new(),
        };
        // Assigned one by one, so that an error wipes the earlier copies.
        fields.password = read(self.password_text_area)?;
        fields.confirmation = read(self.confirmation_text_area)?;
        Ok(fields)
    }

    /// Check the form and show the result.
    ///
    /// The caller must not hold the graphics lock. The check of the accounts
    /// can suspend, so the lock covers only the read of the form and the
    /// update of the widgets. The window and its widgets belong to `self`, so
    /// they stay live between the two.
    pub async fn authenticate(&mut self) -> Result<()> {
        let fields = {
            let _guard = self.graphics_manager.lock().await;
            self.read_fields()
        };
        let result = match fields {
            #[cfg(feature = "session-lock")]
            Ok(fields) if let Some(user) = self.locked_user => self.unlock(user, fields).await,
            Ok(mut fields) => self.check(&mut fields).await,
            Err(error) => Err(error),
        };

        let _guard = self.graphics_manager.lock().await;
        match &result {
            // No session starts until the account has a password.
            Err(Error::AuthenticationFailed(authentication::Error::PasswordNotSet)) => {
                self.start_first_password();
                return Ok(());
            }
            // Another login created the first account: log in normally.
            Err(Error::AuthenticationFailed(authentication::Error::AccountAlreadyExists)) => {
                self.stop_first_account();
            }
            // Another login set a password first: log in normally.
            Err(Error::AuthenticationFailed(authentication::Error::PasswordAlreadySet)) => {
                self.stop_first_password();
            }
            _ => {}
        }
        if let Err(error) = &result {
            self.print_error(error);
        }
        result
    }

    /// Check the password of the locked session. This function does not use
    /// LVGL.
    ///
    /// Only root reads the account records, and the shell has the identity of
    /// the user. The retry limit is the one of the login.
    #[cfg(feature = "session-lock")]
    async fn unlock(&mut self, user: UserIdentifier, fields: Fields) -> Result<()> {
        use authentication::Error as AuthenticationError;

        let context = self.context;
        let task = context.task_manager.get_current_task_identifier().await;
        let check = shell_authentication::run_as_root(
            context.task_manager,
            task,
            "Session unlock",
            move |task| async move {
                // The account can have a new name since the start of the session.
                let name = context.users_manager.get_user_name(user).map_err(|error| {
                    LoginError::Authentication(AuthenticationError::FailedToGetUserIdentifier(
                        error,
                    ))
                })?;
                let authentication_context = authentication::Context {
                    virtual_file_system: context.virtual_file_system,
                    task_manager: context.task_manager,
                    users_manager: context.users_manager,
                    task,
                };
                shell_authentication::authenticate_login(
                    &authentication_context,
                    context.time_manager,
                    &name,
                    &fields.password,
                )
                .await
            },
        );
        match check.await {
            Some(Ok(authenticated)) if authenticated == user => {}
            Some(Ok(_)) => {
                return Err(Error::AuthenticationFailed(
                    AuthenticationError::InvalidPassword,
                ));
            }
            // The password was removed after the user selected the lock. A login
            // could not open the session again, so it must not stay locked.
            Some(Err(LoginError::Authentication(AuthenticationError::PasswordNotSet))) => {}
            Some(Err(LoginError::Authentication(error))) => {
                return Err(Error::AuthenticationFailed(error));
            }
            Some(Err(LoginError::Wait)) => return Err(Error::AuthenticationWait),
            // The task did not start.
            None => return Err(Error::FailedToSetTaskUser(xila::task::Error::TooManyTasks)),
        }
        // After a new start of the shell, its task needs the identity again.
        self.start_session(user).await
    }

    /// Check the credentials and start the session. This function does not
    /// use LVGL.
    async fn check(&mut self, fields: &mut Fields) -> Result<()> {
        let user_name = fields.user_name.as_str();
        let password = fields.password.as_str();
        let confirmation = fields.confirmation.as_str();

        // - Check the user name and the password
        let task_manager = &self.context.task_manager;
        let task = task_manager.get_current_task_identifier().await;
        let authentication_context = authentication::Context {
            virtual_file_system: self.context.virtual_file_system,
            task_manager,
            users_manager: self.context.users_manager,
            task,
        };
        let user_identifier = if self.creating_first_account {
            if user_name.is_empty() {
                return Err(Error::AuthenticationFailed(
                    authentication::Error::InvalidUserName,
                ));
            }
            if password.is_empty() {
                return Err(Error::AuthenticationFailed(
                    authentication::Error::EmptyPassword,
                ));
            }
            if password != confirmation {
                return Err(Error::PasswordsDoNotMatch);
            }
            authentication::user::create_first_user(&authentication_context, user_name, password)
                .await
                .map_err(Error::AuthenticationFailed)?
        } else if self.setting_first_password {
            if password.is_empty() {
                return Err(Error::AuthenticationFailed(
                    authentication::Error::EmptyPassword,
                ));
            }
            if password != confirmation {
                return Err(Error::PasswordsDoNotMatch);
            }
            authentication::user::set_first_password(&authentication_context, user_name, password)
                .await
                .map_err(Error::AuthenticationFailed)?
        } else {
            match shell_authentication::authenticate_login(
                &authentication_context,
                self.context.time_manager,
                user_name,
                password,
            )
            .await
            {
                Ok(user_identifier) => user_identifier,
                Err(LoginError::Authentication(error)) => {
                    return Err(Error::AuthenticationFailed(error));
                }
                Err(LoginError::Wait) => return Err(Error::AuthenticationWait),
            }
        };

        // The assistant runs before the session starts, while the task still
        // has the privileges to store system settings. It opens for an account
        // that may change them, until the user closes it once: a power loss does not
        // lose it.
        #[cfg(feature = "first-boot-assistant")]
        if self
            .context
            .users_manager
            .is_in_group(user_identifier, SUDO_GROUP_IDENTIFIER)
            && self.open_assistant(user_identifier).await
        {
            return Ok(());
        }

        self.start_session(user_identifier).await
    }

    /// Open the assistant and hide the form. Return false when there is no
    /// assistant to show: the session then starts at once.
    #[cfg(feature = "first-boot-assistant")]
    async fn open_assistant(&mut self, user_identifier: UserIdentifier) -> bool {
        match FirstBootAssistant::open(self.context).await {
            Ok(Some(assistant)) => {
                let _guard = self.graphics_manager.lock().await;
                self.set_hidden(true);
                self.assistant = Some((Box::new(assistant), user_identifier));
                true
            }
            Ok(None) => false,
            Err(error) => {
                log::error!("Failed to open the first boot assistant: {error:?}");
                false
            }
        }
    }

    /// Hide or show the form. A hidden form does not take the keypad focus. The
    /// caller holds the graphics lock.
    #[cfg(feature = "first-boot-assistant")]
    fn set_hidden(&mut self, hidden: bool) {
        let flag = lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN;
        // SAFETY: the window is live and the lock is held.
        unsafe {
            if hidden {
                lvgl::lv_obj_add_flag(self.window.as_object(), flag);
            } else {
                lvgl::lv_obj_remove_flag(self.window.as_object(), flag);
            }
        }
    }

    /// Run the open assistant. When it closes, start the session of the
    /// account.
    #[cfg(feature = "first-boot-assistant")]
    async fn run_assistant(&mut self) {
        let Some((assistant, user_identifier)) = &mut self.assistant else {
            return;
        };
        let user_identifier = *user_identifier;
        if assistant.run().await {
            return;
        }
        self.assistant = None;
        Box::pin(self.finish_assistant(user_identifier)).await;
    }

    #[cfg(feature = "first-boot-assistant")]
    async fn finish_assistant(&mut self, user_identifier: UserIdentifier) {
        if let Err(error) = self.start_session(user_identifier).await {
            // The account exists: show the normal login with the error.
            let _guard = self.graphics_manager.lock().await;
            self.set_hidden(false);
            self.stop_first_account();
            self.print_error(&error);
        }
    }

    #[cfg(feature = "first-boot-assistant")]
    pub(crate) fn has_assistant(&self) -> bool {
        self.assistant.is_some()
    }

    #[cfg(not(feature = "first-boot-assistant"))]
    fn has_assistant(&self) -> bool {
        false
    }

    /// Give the task to `user_identifier`: home directory, `HOME` and user.
    async fn start_session(&mut self, user_identifier: UserIdentifier) -> Result<()> {
        let task_manager = &self.context.task_manager;
        let task = task_manager.get_current_task_identifier().await;
        let home = self
            .context
            .virtual_file_system
            .ensure_user_home(task, user_identifier)
            .await
            .map_err(Error::FailedToOpenDirectory)?;
        task_manager
            .set_environment_variable(task, "HOME", home.as_str())
            .map_err(Error::FailedToSetEnvironmentVariable)?;

        // - Set the user
        task_manager
            .set_user(task, user_identifier)
            .map_err(Error::FailedToSetTaskUser)?;

        self.user = Some(user_identifier);

        Ok(())
    }

    pub async fn event_handler(&mut self) {
        #[cfg(feature = "first-boot-assistant")]
        if self.has_assistant() {
            self.run_assistant().await;
            return;
        }
        while self.handle_events_until_submit().await {
            // The check can suspend: it runs without the graphics lock.
            // `authenticate` shows its error.
            let _ = Box::pin(self.authenticate()).await;
            // The session starts: a queued click must not check again.
            if self.user.is_some() || self.has_assistant() {
                break;
            }
        }
    }

    /// Handle the queued events. Return true when the user submits the form.
    async fn handle_events_until_submit(&mut self) -> bool {
        let mut guard = self.graphics_manager.lock().await;
        while let Some(event) = guard
            .with_lvgl(|lvgl| self.window.pop_event(lvgl))
            .ok()
            .flatten()
        {
            // A new user name ends the first password of the previous one.
            if event.code == EventKind::ValueChanged
                && event.is_target(self.user_name_text_area)
                && self.setting_first_password
            {
                self.stop_first_password();
            }
            // If we are typing the user name or the password
            else if event.code == EventKind::ValueChanged
                && (event.is_target(self.user_name_text_area)
                    || event.is_target(self.password_text_area)
                    || event.is_target(self.confirmation_text_area))
            {
                self.clear_error();
            }
            // If the "Login" button is clicked
            else if event.code == EventKind::Clicked && event.is_target(self.button) {
                return true;
            }
        }
        false
    }

    pub fn get_logged_user(&self) -> Option<UserIdentifier> {
        self.user
    }
}
