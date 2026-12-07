use alloc::{
    ffi::CString,
    string::{String, ToString},
};
pub(crate) use core::ffi::CStr;
use xila::authentication;
use xila::graphics::{self, EventKind, OwnedWindow, color::Color, fonts, logo::Logo, lvgl, theme};
use xila::internationalization::t;
use xila::users::UserIdentifier;

use crate::error::{Error, Result};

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
    /// The password that the login gave to `authenticate_user` before it
    /// asked for a first password. `set_first_password` needs it.
    typed_password: String,
    user: Option<UserIdentifier>,
}

impl Drop for Login {
    fn drop(&mut self) {
        wipe(&mut self.typed_password);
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
        // - Lock the graphics
        let mut guard = graphics_manager.lock().await;
        // - Create a window in a session
        let mut window = guard.with_lvgl(|lvgl| graphics_manager.create_window(lvgl))??;

        let widgets = match build(&mut window, &mut guard) {
            Ok(widgets) => widgets,
            Err(error) => {
                // Delete the window in the current session instead of letting
                // `OwnedWindow::drop` queue it behind the held lock.
                let _ = guard.with_lvgl(|lvgl| window.delete(lvgl));
                return Err(error);
            }
        };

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

        let mut login = Login {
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
            typed_password: String::new(),
            user: None,
        };
        if creating_first_account {
            login.start_first_account();
        }
        Ok(login)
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
            let compact = lvgl::lv_obj_get_width(root) < 560 || lvgl::lv_obj_get_height(root) < 360;
            lvgl::lv_obj_set_flex_flow(root, lvgl::LV_FLEX_COLUMN);
            lvgl::lv_obj_set_flex_align(
                root,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
            );

            let card = lvgl::lv_obj_create(root);
            if card.is_null() {
                return Err(Error::FailedToCreateObject);
            }
            theme::set_surface(card, theme::Surface::Card);
            lvgl::lv_obj_set_size(
                card,
                if compact { lvgl::lv_pct(90) } else { 320 },
                lvgl::LV_SIZE_CONTENT,
            );
            lvgl::lv_obj_set_flex_flow(card, lvgl::LV_FLEX_COLUMN);
            lvgl::lv_obj_set_flex_align(
                card,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_START,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
            );
            let padding = if compact { 10 } else { 24 };
            lvgl::lv_obj_set_style_pad_all(card, padding, lvgl::LV_STATE_DEFAULT);
            lvgl::lv_obj_set_style_pad_row(
                card,
                if compact { 8 } else { 12 },
                lvgl::LV_STATE_DEFAULT,
            );
            lvgl::lv_obj_remove_flag(card, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_SCROLLABLE);

            if !compact {
                let logo = Logo::new(card, 2, Color::WHITE)?;
                logo.follow_palette_color(theme::PaletteColor::Foreground);
                lvgl::lv_obj_set_style_margin_bottom(
                    logo.get_inner_object(),
                    8,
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

    pub fn print_error(&mut self, error: Error) {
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

    /// Remove the last error. While a first password is set, the label shows
    /// the instruction again instead.
    pub fn clear_error(&mut self) {
        if self.setting_first_password {
            self.show_message(&authentication::Error::PasswordNotSet.to_string(), false);
            return;
        }
        unsafe {
            lvgl::lv_label_set_text(self.error_label, c"".as_ptr());
            lvgl::lv_obj_add_flag(self.error_label, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN);
        }
    }

    /// Fill the user name, password and confirmation fields. The caller
    /// holds the graphics lock.
    #[cfg(test)]
    pub(crate) fn set_fields(&mut self, user_name: &CStr, password: &CStr, confirmation: &CStr) {
        unsafe {
            lvgl::lv_textarea_set_text(self.user_name_text_area, user_name.as_ptr());
            lvgl::lv_textarea_set_text(self.password_text_area, password.as_ptr());
            lvgl::lv_textarea_set_text(self.confirmation_text_area, confirmation.as_ptr());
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
        }
        self.clear_error();
    }

    /// Go back to the normal login, for example when the user name changes.
    fn stop_first_password(&mut self) {
        self.setting_first_password = false;
        wipe(&mut self.typed_password);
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

    pub async fn authenticate(&mut self) -> Result<()> {
        let (user_name, password, confirmation) = unsafe {
            let user_name = lvgl::lv_textarea_get_text(self.user_name_text_area);
            let user_name = CStr::from_ptr(user_name);

            let user_name = user_name.to_str().map_err(Error::InvalidUtf8)?;

            let password = lvgl::lv_textarea_get_text(self.password_text_area);
            let password = CStr::from_ptr(password);
            let password = password.to_str().map_err(Error::InvalidUtf8)?;

            let confirmation = lvgl::lv_textarea_get_text(self.confirmation_text_area);
            let confirmation = CStr::from_ptr(confirmation);
            let confirmation = confirmation.to_str().map_err(Error::InvalidUtf8)?;

            (user_name, password, confirmation)
        };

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
            match authentication::user::create_first_user(
                &authentication_context,
                user_name,
                password,
            )
            .await
            {
                Ok(user_identifier) => user_identifier,
                Err(authentication::Error::AccountAlreadyExists) => {
                    self.stop_first_account();
                    return Err(Error::AuthenticationFailed(
                        authentication::Error::AccountAlreadyExists,
                    ));
                }
                Err(error) => return Err(Error::AuthenticationFailed(error)),
            }
        } else if self.setting_first_password {
            if password.is_empty() {
                return Err(Error::AuthenticationFailed(
                    authentication::Error::EmptyPassword,
                ));
            }
            if password != confirmation {
                return Err(Error::PasswordsDoNotMatch);
            }
            let result = authentication::user::set_first_password(
                &authentication_context,
                user_name,
                &self.typed_password,
                password,
            )
            .await;
            // A retry passes the wiped, empty value. That is the value that a
            // record with an empty password needs, and a record with an empty
            // hash does not use it.
            wipe(&mut self.typed_password);
            match result {
                Ok(user_identifier) => user_identifier,
                // Another login set a password first: log in normally.
                Err(error @ authentication::Error::PasswordAlreadySet) => {
                    self.stop_first_password();
                    return Err(Error::AuthenticationFailed(error));
                }
                Err(error) => return Err(Error::AuthenticationFailed(error)),
            }
        } else {
            match authentication::user::authenticate_user(
                &authentication_context,
                user_name,
                password,
            )
            .await
            {
                Ok(user_identifier) => user_identifier,
                // No session starts until the account has a password.
                Err(authentication::Error::PasswordNotSet) => {
                    wipe(&mut self.typed_password);
                    self.typed_password.push_str(password);
                    self.start_first_password();
                    return Ok(());
                }
                Err(error) => return Err(Error::AuthenticationFailed(error)),
            }
        };

        let home = self
            .context
            .virtual_file_system
            .ensure_user_home(task, user_identifier)
            .await
            .map_err(Error::FailedToOpenDirectory)?;
        task_manager
            .set_environment_variable(task, "HOME", home.as_str())
            .await
            .map_err(Error::FailedToSetEnvironmentVariable)?;

        // - Set the user
        task_manager
            .set_user(task, user_identifier)
            .await
            .map_err(Error::FailedToSetTaskUser)?;

        self.user = Some(user_identifier);

        Ok(())
    }

    pub async fn event_handler(&mut self) {
        let mut guard = self.graphics_manager.lock().await;
        // Take each event in a short session; the guard stays held across the
        // awaited authentication below.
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
                let result = self.authenticate().await;

                if let Err(error) = result {
                    self.print_error(error);
                }
            }
        }
    }

    pub fn get_logged_user(&self) -> Option<UserIdentifier> {
        self.user
    }
}
