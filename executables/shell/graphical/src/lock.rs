//! The session lock (Cargo feature `session-lock`).
//!
//! After the screen turned off, the running session stays hidden until the
//! password of its account is correct. The programs continue to run.
//!
//! The lock hides each child of the screen except the status bar and its form.
//! It does this again at the start of each refresh of the display, so a dialog
//! or a list that opens during the lock is never drawn. LVGL gives no press to a
//! hidden object, and Core closes the on-screen keyboard of a hidden text input.
//! The keypad stays in the group of the form. The shell deletes its gesture and
//! key callbacks for this time.

use alloc::boxed::Box;
use core::{cell::Cell, ptr::null_mut};
use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use xila::{
    executable::ExecutableContext,
    graphics::{self, GraphicsGuard, InputGroup, lvgl},
    log::warning,
    users::UserIdentifier,
};

use crate::{error::Result, layout::Layout, login::Login};

type Object = *mut lvgl::lv_obj_t;

const HIDDEN: lvgl::lv_obj_flag_t = lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN;
/// Marks the objects that the lock hid, so that it shows only these again.
const HIDDEN_BY_LOCK: lvgl::lv_obj_flag_t = lvgl::lv_obj_flag_t_LV_OBJ_FLAG_USER_4;

/// The account of the locked session. It is not in the shell, so that a new
/// start of the shell does not open the session.
static LOCKED_USER: Mutex<CriticalSectionRawMutex, Cell<Option<UserIdentifier>>> =
    Mutex::new(Cell::new(None));

/// The account that must authenticate, or `None` when no session is locked.
pub(crate) fn locked_user() -> Option<UserIdentifier> {
    LOCKED_USER.lock(Cell::get)
}

/// The objects that the event callbacks read. The address must not change.
struct Cover {
    screen: Object,
    header: Object,
    /// The window of the form, or null.
    form: Object,
    /// The group of the form, or null: then the keys go to no object.
    group: *mut lvgl::lv_group_t,
}

impl Cover {
    /// Hide the session and take each keypad, also a new one.
    ///
    /// # Safety
    ///
    /// The caller holds the graphics lock and the objects are live.
    unsafe fn apply(&self) {
        // SAFETY: guaranteed by the caller.
        unsafe {
            // Necessary if LVGL had no memory for the callback of the refresh.
            self.hide_session();
            for_each_keypad(|device| {
                if lvgl::lv_indev_get_group(device) == self.group {
                    return;
                }
                lvgl::lv_indev_set_group(device, self.group);
                // The device can be new: register its callback one time.
                let data = core::ptr::from_ref(self).cast_mut().cast();
                lvgl::lv_indev_remove_event_cb_with_user_data(device, Some(Self::key), data);
                lvgl::lv_indev_add_event_cb(
                    device,
                    Some(Self::key),
                    lvgl::lv_event_code_t_LV_EVENT_KEY,
                    data,
                );
            });
        }
    }

    unsafe fn hide_session(&self) {
        // SAFETY: the caller holds the graphics lock and the screen is live.
        unsafe {
            for index in 0..lvgl::lv_obj_get_child_count(self.screen) as i32 {
                let child = lvgl::lv_obj_get_child(self.screen, index);
                if child != self.header
                    && child != self.form
                    && !lvgl::lv_obj_has_flag(child, HIDDEN)
                {
                    lvgl::lv_obj_add_flag(child, HIDDEN | HIDDEN_BY_LOCK);
                }
            }
        }
    }

    unsafe fn show_session(&self) {
        // SAFETY: the caller holds the graphics lock and the screen is live.
        unsafe {
            for index in 0..lvgl::lv_obj_get_child_count(self.screen) as i32 {
                let child = lvgl::lv_obj_get_child(self.screen, index);
                if lvgl::lv_obj_has_flag(child, HIDDEN_BY_LOCK) {
                    lvgl::lv_obj_remove_flag(child, HIDDEN | HIDDEN_BY_LOCK);
                }
            }
        }
    }

    /// Hide what opened since the last refresh. LVGL sends no event when an
    /// object becomes visible, but it then refreshes the display. It sends this
    /// event before it calculates the layout and the areas to draw.
    unsafe extern "C" fn refresh_started(event: *mut lvgl::lv_event_t) {
        // SAFETY: the lock removes this callback before it frees the cover.
        unsafe { (*lvgl::lv_event_get_user_data(event).cast::<Self>()).hide_session() };
    }

    /// Keep the keypad. LVGL sends this event before it reads the group of the
    /// device, so a dialog that took the device gets no key.
    unsafe extern "C" fn key(event: *mut lvgl::lv_event_t) {
        // SAFETY: the lock removes this callback before it frees the cover.
        unsafe {
            let cover = &*lvgl::lv_event_get_user_data(event).cast::<Self>();
            let device = lvgl::lv_event_get_target(event).cast::<lvgl::lv_indev_t>();
            if lvgl::lv_indev_get_group(device) != cover.group {
                lvgl::lv_indev_set_group(device, cover.group);
            }
        }
    }
}

/// Call `visit` for each keypad.
///
/// # Safety
///
/// The caller holds the graphics lock, and `visit` deletes no device.
pub(crate) unsafe fn for_each_keypad(mut visit: impl FnMut(*mut lvgl::lv_indev_t)) {
    // SAFETY: guaranteed by the caller.
    unsafe {
        let mut device = lvgl::lv_indev_get_next(null_mut());
        while !device.is_null() {
            if lvgl::lv_indev_get_type(device) == lvgl::lv_indev_type_t_LV_INDEV_TYPE_KEYPAD {
                visit(device);
            }
            device = lvgl::lv_indev_get_next(device);
        }
    }
}

/// The lock of a session. The session stays hidden until [`Self::release`].
///
/// A drop without a release keeps the session locked for the next shell.
pub(crate) struct Lock {
    manager: &'static graphics::Manager,
    user: UserIdentifier,
    /// The parent of the application windows.
    body: Object,
    cover: Box<Cover>,
    group: Option<InputGroup>,
    form: Option<Login>,
    /// The log has the reason why there is no form.
    reported: bool,
}

impl Lock {
    /// Hide the session of `user`. The first [`Self::run`] shows the form.
    ///
    /// The layout must outlive the lock.
    pub(crate) fn new(
        _guard: &mut GraphicsGuard<'_>,
        layout: &Layout,
        user: UserIdentifier,
    ) -> Self {
        LOCKED_USER.lock(|locked| locked.set(Some(user)));
        let cover = Box::new(Cover {
            screen: layout.screen(),
            header: layout.header(),
            form: null_mut(),
            group: null_mut(),
        });
        // SAFETY: the guard holds the graphics lock and the layout keeps the
        // objects. Drop removes the callbacks before it frees the cover.
        unsafe {
            lvgl::lv_display_add_event_cb(
                lvgl::lv_obj_get_display(cover.screen),
                Some(Cover::refresh_started),
                lvgl::lv_event_code_t_LV_EVENT_REFR_START,
                (&raw const *cover).cast_mut().cast(),
            );
            // Not at the next refresh: a press could come before it.
            cover.apply();
        }
        Self {
            manager: graphics::ffi_manager(),
            user,
            body: layout.get_windows_parent(),
            cover,
            group: None,
            form: None,
            reported: false,
        }
    }

    /// Handle the form. Return true after the account authenticated.
    pub(crate) async fn run(&mut self, context: &'static ExecutableContext) -> bool {
        {
            let mut guard = self.manager.lock().await;
            if self.form.is_none()
                && let Err(error) = self.create_form(&mut guard, context)
                && !core::mem::replace(&mut self.reported, true)
            {
                // The session stays hidden, and the next run tries again.
                warning!("Failed to create the form of the session lock: {error:?}");
            }
            // SAFETY: the guard holds the graphics lock.
            unsafe { self.cover.apply() };
        }
        let Some(form) = &mut self.form else {
            return false;
        };
        form.event_handler().await;
        form.get_logged_user().is_some()
    }

    fn create_form(
        &mut self,
        guard: &mut GraphicsGuard<'_>,
        context: &'static ExecutableContext,
    ) -> Result<()> {
        if self.group.is_none() {
            let group = guard.with_lvgl(InputGroup::create)??;
            self.cover.group = group.as_ptr();
            self.group = Some(group);
        }
        // The form is a child of the screen, because the body is hidden. Its
        // widgets join the group of the lock, not the group of the applications.
        // SAFETY: the guard holds the graphics lock until the two values are
        // back. The screen and the body are live and in no window.
        let form = unsafe {
            let screen = self.cover.screen;
            guard.with_lvgl(|lvgl| self.manager.set_window_parent(lvgl, screen))?;
            let applications = lvgl::lv_group_get_default();
            lvgl::lv_group_set_default(self.cover.group);
            let form = Login::for_locked_session(context, self.manager, guard, self.user);
            lvgl::lv_group_set_default(applications);
            guard.with_lvgl(|lvgl| self.manager.set_window_parent(lvgl, self.body))?;
            form?
        };
        self.cover.form = form.window_object();
        // SAFETY: the guard holds the graphics lock and the window is live.
        unsafe { lvgl::lv_obj_set_flex_grow(self.cover.form, 1) };
        form.focus_password();
        self.form = Some(form);
        Ok(())
    }

    /// Show the session again. The caller must not hold the graphics lock.
    pub(crate) fn release(self) {
        LOCKED_USER.lock(|locked| locked.set(None));
    }

    pub(crate) fn form(&mut self) -> Option<&mut Login> {
        self.form.as_mut()
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        // The form deletes its window in its own graphics session.
        self.form = None;
        let mut guard = self.manager.synchronous_lock();
        let data: *mut core::ffi::c_void = (&raw const *self.cover).cast_mut().cast();
        // SAFETY: the guard excludes the callbacks. The layout keeps the screen.
        unsafe {
            lvgl::lv_display_remove_event_cb_with_user_data(
                lvgl::lv_obj_get_display(self.cover.screen),
                Some(Cover::refresh_started),
                data,
            );
            for_each_keypad(|device| {
                lvgl::lv_indev_remove_event_cb_with_user_data(device, Some(Cover::key), data);
            });
            if locked_user().is_none() {
                self.cover.show_session();
            }
        }
        // LVGL then leaves the keypad without a group: the keys go to no
        // object until the shell assigns the keypad.
        if let Some(group) = self.group.take() {
            let _ = guard.with_lvgl(|lvgl| group.delete(lvgl));
        }
    }
}
