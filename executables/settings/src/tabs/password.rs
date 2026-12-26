use crate::error::Result;
use alloc::{boxed::Box, ffi::CString, string::String};
use shell_authentication::PasswordChangeError;
use xila::authentication;
use xila::graphics::{self, Event, EventKind, lvgl};
use xila::internationalization::t;

pub struct PasswordTab {
    context: &'static xila::executable::ExecutableContext,
    tab_container: *mut lvgl::lv_obj_t,
    current_password_text_area: *mut lvgl::lv_obj_t,
    new_password_text_area: *mut lvgl::lv_obj_t,
    confirm_password_text_area: *mut lvgl::lv_obj_t,
    change_password_button: *mut lvgl::lv_obj_t,
    password_status_label: *mut lvgl::lv_obj_t,
    change_requested: bool,
}

/// A copy of a password field, overwritten with zeros when dropped.
struct Secret(String);

impl AsRef<str> for Secret {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        // SAFETY: zero bytes are valid UTF-8.
        for byte in unsafe { self.0.as_bytes_mut() } {
            // SAFETY: `byte` is a valid reference. Volatile writes are not
            // optimized away.
            unsafe { core::ptr::write_volatile(byte, 0) };
        }
    }
}

impl PasswordTab {
    pub fn new(context: &'static xila::executable::ExecutableContext) -> Self {
        Self {
            context,
            tab_container: core::ptr::null_mut(),
            current_password_text_area: core::ptr::null_mut(),
            new_password_text_area: core::ptr::null_mut(),
            confirm_password_text_area: core::ptr::null_mut(),
            change_password_button: core::ptr::null_mut(),
            password_status_label: core::ptr::null_mut(),
            change_requested: false,
        }
    }

    /// Fill the form and click the button. The caller holds the graphics lock.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn submit(&self, current: &core::ffi::CStr, new: &core::ffi::CStr) {
        unsafe {
            lvgl::lv_textarea_set_text(self.current_password_text_area, current.as_ptr());
            lvgl::lv_textarea_set_text(self.new_password_text_area, new.as_ptr());
            lvgl::lv_textarea_set_text(self.confirm_password_text_area, new.as_ptr());
            lvgl::lv_obj_send_event(
                self.change_password_button,
                lvgl::lv_event_code_t_LV_EVENT_CLICKED,
                core::ptr::null_mut(),
            );
        }
    }

    /// The text of the status line. The caller holds the graphics lock.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn status(&self) -> String {
        // SAFETY: the label is live and the caller holds the lock.
        let text = unsafe {
            core::ffi::CStr::from_ptr(lvgl::lv_label_get_text(self.password_status_label))
        };
        text.to_str().unwrap().into()
    }

    /// Check the fields and copy the current and the new password. The caller
    /// holds the graphics lock.
    fn read_passwords(&self) -> core::result::Result<(Secret, Secret), &'static str> {
        // SAFETY: the text areas are live and the caller holds the lock.
        let read = |text_area| unsafe {
            core::ffi::CStr::from_ptr(lvgl::lv_textarea_get_text(text_area)).to_str()
        };
        let current = read(self.current_password_text_area)
            .map_err(|_| "Invalid characters in current password")?;
        let new =
            read(self.new_password_text_area).map_err(|_| "Invalid characters in new password")?;
        let confirm = read(self.confirm_password_text_area)
            .map_err(|_| "Invalid characters in confirm password")?;

        if current.is_empty() {
            return Err("Current password cannot be empty");
        }
        if new.is_empty() {
            return Err("New password cannot be empty");
        }
        if new != confirm {
            return Err("New passwords do not match");
        }
        Ok((Secret(String::from(current)), Secret(String::from(new))))
    }

    /// Change the password of the user that runs Settings. This function does
    /// not use LVGL.
    async fn change_password(
        &self,
        current: Secret,
        new: Secret,
    ) -> core::result::Result<(), &'static str> {
        let task_manager = self.context.task_manager;
        let context = authentication::Context {
            virtual_file_system: self.context.virtual_file_system,
            task_manager,
            users_manager: self.context.users_manager,
            task: task_manager.get_current_task_identifier().await,
        };
        shell_authentication::change_own_password(context, self.context.time_manager, current, new)
            .await
            .map_err(|error| match error {
                PasswordChangeError::Wait => t!("password.errors.wait"),
                PasswordChangeError::WrongPassword => t!("password.errors.incorrect"),
                PasswordChangeError::System => t!("password.errors.system"),
            })
    }

    /// Change the password if an event asked for it. The caller must not hold
    /// the graphics lock: the change reads and writes the account files.
    pub async fn run_pending(&mut self, graphics_manager: &'static graphics::Manager) {
        if core::mem::take(&mut self.change_requested) {
            // The state of the change is large, and Settings keeps the future
            // of this function as long as the window.
            Box::pin(self.apply_change(graphics_manager)).await;
        }
    }

    async fn apply_change(&mut self, graphics_manager: &'static graphics::Manager) {
        let passwords = {
            let _guard = graphics_manager.lock().await;
            self.read_passwords()
        };
        let result = match passwords {
            Ok((current, new)) => {
                let is_short = shell_authentication::is_short_password(&new.0);
                self.change_password(current, new).await.map(|()| is_short)
            }
            Err(message) => Err(message),
        };

        let _guard = graphics_manager.lock().await;
        match result {
            Ok(is_short) => {
                // A short password gives a warning only: it is already set.
                let message = if is_short {
                    t!("password.warnings.short_password")
                } else {
                    "Password changed successfully!"
                };
                self.set_password_status(message, false);
                self.clear_password_fields();
            }
            Err(message) => self.set_password_status(message, true),
        }
    }

    fn set_password_status(&mut self, message: &str, is_error: bool) {
        let message_cstr = CString::new(message).unwrap_or_default();
        unsafe {
            lvgl::lv_label_set_text(self.password_status_label, message_cstr.as_ptr());

            lvgl::lv_theme_shadcn_set_error(self.password_status_label, is_error);
            // The label is the last object of the form, below the fold of a
            // small screen.
            lvgl::lv_obj_scroll_to_view_recursive(self.password_status_label, false);
        }
    }

    fn clear_password_fields(&mut self) {
        unsafe {
            lvgl::lv_textarea_set_text(self.current_password_text_area, c"".as_ptr());
            lvgl::lv_textarea_set_text(self.new_password_text_area, c"".as_ptr());
            lvgl::lv_textarea_set_text(self.confirm_password_text_area, c"".as_ptr());
        }
    }
}

impl PasswordTab {
    /// Build the tab. The caller holds the graphics lock.
    pub fn create_ui(
        &mut self,
        parent_tabview: *mut lvgl::lv_obj_t,
    ) -> Result<*mut lvgl::lv_obj_t> {
        let tab_container = unsafe {
            lvgl::lv_tabview_add_tab(parent_tabview, t!(c"password.fields.password").as_ptr())
        };

        if tab_container.is_null() {
            return Err(crate::error::Error::FailedToCreateUiElement);
        }

        self.tab_container = tab_container;

        // Create password change interface
        let (
            current_password_text_area,
            new_password_text_area,
            confirm_password_text_area,
            change_password_button,
            password_status_label,
        ) = unsafe {
            super::setup_page(tab_container);

            // One form card, no wider than a comfortable line of text.
            let form = super::card(tab_container)?;
            lvgl::lv_obj_set_style_max_width(form, 480, 0);
            lvgl::lv_obj_set_style_pad_row(form, 6, 0);

            let field = |name: &core::ffi::CStr| -> Result<*mut lvgl::lv_obj_t> {
                super::caption(form, name)?;
                let text_area = super::check(lvgl::lv_textarea_create(form))?;
                lvgl::lv_textarea_set_password_mode(text_area, true);
                lvgl::lv_textarea_set_one_line(text_area, true);
                lvgl::lv_obj_set_width(text_area, lvgl::lv_pct(100));
                lvgl::lv_obj_set_style_margin_bottom(text_area, 6, 0);
                Ok(text_area)
            };
            let current_password_text_area = field(t!(c"password.fields.current"))?;
            let new_password_text_area = field(t!(c"password.fields.new"))?;
            let confirm_password_text_area = field(t!(c"password.fields.confirm"))?;

            // Change password button
            let change_password_button = super::check(lvgl::lv_button_create(form))?;
            lvgl::lv_obj_set_width(change_password_button, lvgl::lv_pct(100));

            let button_label = lvgl::lv_label_create(change_password_button);
            lvgl::lv_label_set_text(button_label, t!(c"password.actions.change").as_ptr());
            lvgl::lv_obj_center(button_label);

            // Status label
            let password_status_label = super::check(lvgl::lv_label_create(form))?;
            lvgl::lv_label_set_text(password_status_label, c"".as_ptr());
            lvgl::lv_obj_set_width(password_status_label, lvgl::lv_pct(100));
            lvgl::lv_label_set_long_mode(
                password_status_label,
                lvgl::lv_label_long_mode_t_LV_LABEL_LONG_MODE_WRAP,
            );

            (
                current_password_text_area,
                new_password_text_area,
                confirm_password_text_area,
                change_password_button,
                password_status_label,
            )
        };

        // Store UI components
        self.current_password_text_area = current_password_text_area;
        self.new_password_text_area = new_password_text_area;
        self.confirm_password_text_area = confirm_password_text_area;
        self.change_password_button = change_password_button;
        self.password_status_label = password_status_label;

        Ok(tab_container)
    }

    pub fn handle_event(&mut self, event: &Event) -> bool {
        // Handle password change button click
        if event.code == EventKind::Clicked && event.is_target(self.change_password_button) {
            self.change_requested = true;
            return true; // Event was handled
        }

        false // Event not handled by this tab
    }
}
