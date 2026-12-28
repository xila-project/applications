//! The banner for the messages of `/devices/notifications`.
//!
//! The queue keeps the messages. The shell reads one message only when it can show
//! it. A text comes from a program that is not trusted: use it only as the text of a
//! label, never as a format or with color codes.

use alloc::{
    boxed::Box,
    ffi::CString,
    format,
    string::{String, ToString},
};
use core::ptr::null_mut;
use portable_atomic::{AtomicPtr, Ordering};
use xila::{
    executable::ExecutableContext,
    file_system::AccessFlags,
    graphics::{
        self, GraphicsGuard, ScreenState, fonts, lvgl,
        page::{self, pixels},
        symbol, theme,
    },
    internationalization::t,
    io_error::Kind,
    log::warning,
    users::UserIdentifier,
    virtual_file_system::File,
};

use crate::{
    error::{Error, Result},
    notification_queue::{Level, MAXIMUM_RECORD_LENGTH, Notification, PATH},
    views::checked,
};

type Object = *mut lvgl::lv_obj_t;

/// Time that a banner stays without a tap, in milliseconds.
const DURATION: u32 = 5_000;
/// The same time for an error of a verified message. The limit lets the next
/// messages appear.
const ERROR_DURATION: u32 = 60_000;
/// Lines of the title of a message.
const MAXIMUM_TITLE_LINES: i32 = 2;
/// Lines of the text of a message.
const MAXIMUM_TEXT_LINES: i32 = 3;

pub(crate) struct Notifications {
    file: File<'static>,
    /// The visible banner, or null. The deletion of the banner clears it. Its
    /// callback has this address, so the value stays in its box.
    banner: AtomicPtr<lvgl::lv_obj_t>,
}

impl Notifications {
    /// Open the queue. Only root can read it, so call this before the login.
    /// Return `None` on a board that did not mount it.
    pub(crate) async fn open(context: &'static ExecutableContext) -> Option<Box<Self>> {
        let task = context.task_manager.get_current_task_identifier().await;
        let flags = AccessFlags::Read.into();
        match File::open(context.virtual_file_system, task, PATH, flags).await {
            Ok(file) => Some(Box::new(Self {
                file,
                banner: AtomicPtr::new(null_mut()),
            })),
            Err(Kind::NotFound) => None,
            Err(error) => {
                warning!("Failed to open the notifications: {error:?}");
                None
            }
        }
    }

    /// Show the next message for the session of `user` at the top of `body`. If no
    /// user can see the session, `user` is `None`: close the banner and leave the
    /// messages in the queue.
    ///
    /// The message stays in the queue while a banner is visible, the screen is off or
    /// another task uses the graphics. This function is not `async`, so that the
    /// future of the shell does not keep the record.
    #[inline(never)]
    pub(crate) fn run(&mut self, user: Option<UserIdentifier>, body: Object) {
        let manager = graphics::ffi_manager();
        // Without a user, only a visible banner needs work. With a user, it stays.
        let is_visible = !self.banner.load(Ordering::Relaxed).is_null();
        let is_dark = manager.get_screen_state() == ScreenState::Off;
        if is_visible == user.is_some() || (is_dark && user.is_some()) {
            return;
        }
        let Some(mut guard) = manager.try_lock() else {
            return;
        };
        let Some(user) = user else {
            self.close(&mut guard);
            return;
        };
        let mut record = [0; MAXIMUM_RECORD_LENGTH];
        let length = match self.file.as_synchronous_file_mut().read(&mut record) {
            Ok(length @ 1..) => length,
            _ => return,
        };
        let Some(message) = Notification::parse(&record[..length]) else {
            return;
        };
        // The messages of another user can be private: discard them.
        let sender = UserIdentifier::new(message.user);
        if sender != UserIdentifier::ROOT && !sender.is_service() && sender != user {
            return;
        }
        // SAFETY: the session holds the graphics lock, and the layout keeps `body`.
        let result = guard.with_lvgl(|_| unsafe { self.show(&message, body) });
        if let Err(error) = result.map_err(Error::from).flatten() {
            warning!("Failed to show a notification: {error:?}");
        }
    }

    /// Delete the visible banner. It is on the top layer, above each form and window.
    pub(crate) fn close(&self, guard: &mut GraphicsGuard<'_>) {
        let _ = guard.with_lvgl(|_| {
            // SAFETY: the session holds the graphics lock. The pointer is null or a
            // live banner. LVGL ignores null.
            unsafe { lvgl::lv_obj_delete(self.banner.load(Ordering::Relaxed)) };
        });
    }

    #[cfg(test)]
    pub(crate) fn banner(&self) -> Object {
        self.banner.load(Ordering::Relaxed)
    }

    /// # Safety
    ///
    /// The caller holds the graphics lock and `body` is live.
    unsafe fn show(&self, message: &Notification<'_>, body: Object) -> Result<()> {
        // SAFETY: guaranteed by the caller.
        unsafe {
            let banner = checked(lvgl::lv_obj_create(lvgl::lv_layer_top()))?;
            let duration = match message.level {
                // A program that is not verified must not delay the next messages.
                Level::Error if message.is_verified() => ERROR_DURATION,
                Level::Error | Level::Warning | Level::Information => DURATION,
            };
            if let Err(error) = fill(banner, message, body).and_then(|()| {
                checked(lvgl::lv_obj_add_event_cb(
                    banner,
                    Some(handle_event),
                    lvgl::lv_event_code_t_LV_EVENT_ALL,
                    (&raw const self.banner).cast_mut().cast(),
                ))
            }) {
                lvgl::lv_obj_delete(banner);
                return Err(error);
            }
            self.banner.store(banner, Ordering::Relaxed);
            lvgl::lv_obj_delete_delayed(banner, duration);
        }
        Ok(())
    }
}

impl Drop for Notifications {
    fn drop(&mut self) {
        self.close(&mut graphics::ffi_manager().synchronous_lock());
    }
}

/// Close the banner after a tap, and forget a banner that LVGL deletes.
unsafe extern "C" fn handle_event(event: *mut lvgl::lv_event_t) {
    // SAFETY: LVGL gives a live event under the graphics lock. The user data is
    // `Notifications::banner`, whose owner deletes the banner first.
    unsafe {
        match lvgl::lv_event_get_code(event) {
            lvgl::lv_event_code_t_LV_EVENT_CLICKED => {
                lvgl::lv_obj_delete(lvgl::lv_event_get_current_target(event).cast());
            }
            lvgl::lv_event_code_t_LV_EVENT_DELETE => {
                let banner: *const AtomicPtr<lvgl::lv_obj_t> =
                    lvgl::lv_event_get_user_data(event).cast();
                (*banner).store(null_mut(), Ordering::Relaxed);
            }
            _ => {}
        }
    }
}

/// Place the banner at the top of `body` and add the texts.
///
/// # Safety
///
/// The caller holds the graphics lock, and both objects are live.
unsafe fn fill(banner: Object, message: &Notification<'_>, body: Object) -> Result<()> {
    // SAFETY: guaranteed by the caller.
    unsafe {
        let mut area = lvgl::lv_area_t::default();
        lvgl::lv_obj_get_coords(body, &mut area);
        let width = lvgl::lv_area_get_width(&area) - 2 * pixels(page::MARGIN);
        lvgl::lv_obj_set_size(
            banner,
            width.min(pixels(page::FORM_WIDTH)),
            lvgl::LV_SIZE_CONTENT,
        );
        lvgl::lv_obj_align(
            banner,
            lvgl::lv_align_t_LV_ALIGN_TOP_MID,
            0,
            area.y1 + pixels(4),
        );
        lvgl::lv_obj_remove_flag(
            banner,
            lvgl::lv_obj_flag_t_LV_OBJ_FLAG_SCROLLABLE
                | lvgl::lv_obj_flag_t_LV_OBJ_FLAG_CLICK_FOCUSABLE,
        );
        lvgl::lv_obj_set_flex_flow(banner, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_COLUMN);
        lvgl::lv_obj_set_style_pad_all(banner, pixels(page::GAP), lvgl::LV_STATE_DEFAULT);
        lvgl::lv_obj_set_style_pad_row(banner, pixels(2), lvgl::LV_STATE_DEFAULT);
        theme::set_surface(banner, theme::Surface::Popover);

        let symbol = match message.level {
            Level::Error | Level::Warning => symbol::WARNING,
            Level::Information => symbol::BELL,
        }
        .to_str()
        .map_err(Error::InvalidUtf8)?;
        // The words come before the name, so that a long name cannot hide them.
        let source: String = match message.get_package() {
            Some(package) => package.into(),
            None => t!("notification.not_verified", source = message.source).to_string(),
        };
        let source = add_label(
            banner,
            format!("{symbol} {source}"),
            fonts::get_font_small(),
            1,
        )?;
        if let Some(color) = theme::get_palette_color(source, theme::PaletteColor::MutedForeground)
        {
            lvgl::lv_obj_set_style_text_color(
                source,
                color.into_lvgl_color(),
                lvgl::LV_STATE_DEFAULT,
            );
        }
        add_label(
            banner,
            message.title.into(),
            fonts::get_font_medium(),
            MAXIMUM_TITLE_LINES,
        )?;
        if !message.text.is_empty() {
            add_label(
                banner,
                message.text.into(),
                fonts::get_font_small(),
                MAXIMUM_TEXT_LINES,
            )?;
        }
    }
    Ok(())
}

/// Add a label of at most `lines` lines. Dots replace the end of a longer text.
///
/// # Safety
///
/// The caller holds the graphics lock and `parent` is live.
unsafe fn add_label(
    parent: Object,
    text: String,
    font: &'static lvgl::lv_font_t,
    lines: i32,
) -> Result<Object> {
    let text = CString::new(text).map_err(Error::NullCharacterInString)?;
    // SAFETY: guaranteed by the caller. LVGL copies the text.
    unsafe {
        let label = checked(lvgl::lv_label_create(parent))?;
        lvgl::lv_obj_set_width(label, lvgl::lv_pct(100));
        lvgl::lv_obj_set_style_text_font(label, font, lvgl::LV_STATE_DEFAULT);
        lvgl::lv_label_set_max_lines(label, lines);
        lvgl::lv_label_set_long_mode(label, lvgl::lv_label_long_mode_t_LV_LABEL_LONG_MODE_DOTS);
        lvgl::lv_label_set_text(label, text.as_ptr());
        Ok(label)
    }
}
