//! The first boot assistant (Cargo feature `first-boot-assistant`).
//!
//! The graphical shell opens it at the login of an account in the `sudo`
//! group until the user closes it once. The first account is in that group. The
//! assistant shows the Wi-Fi panel of the Network tab, then the time zone
//! section of the General tab. A button skips each step. A marker file records
//! that the assistant closed (decision record 0052).

use alloc::boxed::Box;
use xila::executable::ExecutableContext;
#[cfg(feature = "network-settings")]
use xila::file_system::{AccessFlags, Path};
use xila::graphics::{self, EventKind, OwnedWindow, fonts, lvgl, page, theme};
use xila::internationalization::t;
use xila::log;
#[cfg(feature = "network-settings")]
use xila::virtual_file_system::Directory;
use xila::virtual_file_system::File;

use crate::error::Result;
#[cfg(feature = "network-settings")]
use crate::tabs::network::wifi::{WifiPanel, station_capabilities};
use crate::tabs::{self, time_zone::TimeZoneSection};

/// The marker of a closed assistant. It is in the application configuration,
/// which a factory reset empties and an account reset keeps.
pub const FIRST_BOOT_MARKER_PATH: &str = "/configuration/applications/first_boot_assistant";

/// The interval between two reads of the Wi-Fi state, as in Settings.
#[cfg(feature = "network-settings")]
const WIFI_REFRESH_INTERVAL: core::time::Duration = core::time::Duration::from_millis(250);
/// The height that the step keeps in a low window, in density-independent
/// pixels: enough for one row of controls. The window then scrolls.
const SHORTEST_STEP: i32 = 64;

enum Step {
    #[cfg(feature = "network-settings")]
    WiFi {
        panel: Box<WifiPanel>,
        refreshed: core::time::Duration,
    },
    TimeZone(Box<TimeZoneSection>),
}

/// What the assistant must do after it handled the queued events.
enum Progress {
    /// Wait for the next event.
    Waiting,
    /// Save the time zone.
    Saving,
    /// Write the marker and close.
    Closed,
}

pub struct FirstBootAssistant {
    context: &'static ExecutableContext,
    graphics_manager: &'static graphics::Manager,
    window: OwnedWindow,
    /// The container of the step, to empty it for the next step.
    #[cfg(feature = "network-settings")]
    page: *mut lvgl::lv_obj_t,
    button: *mut lvgl::lv_obj_t,
    button_label: *mut lvgl::lv_obj_t,
    /// The step is done, so the button continues instead of skipping.
    confirmed: bool,
    /// `None` only while the assistant is dropped.
    step: Option<Step>,
}

impl FirstBootAssistant {
    /// Open the assistant. Return `None` when it already closed once.
    ///
    /// The task must be root, to store the time zone and the marker. The
    /// caller must not hold the graphics lock.
    pub async fn open(context: &'static ExecutableContext) -> Result<Option<Self>> {
        // Any error counts as "no marker": the assistant then shows again.
        if context
            .virtual_file_system
            .get_statistics(&FIRST_BOOT_MARKER_PATH)
            .await
            .is_ok()
        {
            return Ok(None);
        }

        // Read everything before the lock: no await runs under it.
        #[cfg(feature = "network-settings")]
        let station = find_station(context).await.unwrap_or_else(|error| {
            log::warning!("First boot: cannot find a Wi-Fi interface: {error:?}");
            None
        });

        let graphics_manager = graphics::ffi_manager();
        let mut guard = graphics_manager.lock().await;
        // `OwnedWindow::drop` queues the window deletion when the lock is
        // busy, so a construction error can drop the window while the guard is
        // held.
        let mut window = guard.with_lvgl(|lvgl| graphics_manager.create_window(lvgl))??;

        // A header with the title and the button, above the step. The button
        // stays visible above an on-screen keyboard.
        let (page, button, button_label) = unsafe {
            let root = window.as_object_mutable();
            lvgl::lv_obj_set_style_pad_all(root, 0, lvgl::LV_STATE_DEFAULT);
            lvgl::lv_obj_set_style_pad_row(root, 0, lvgl::LV_STATE_DEFAULT);
            lvgl::lv_obj_set_flex_flow(root, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_COLUMN);

            let header = plain_container(root)?;
            lvgl::lv_obj_set_flex_flow(header, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_ROW);
            lvgl::lv_obj_set_flex_align(
                header,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_START,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
            );
            lvgl::lv_obj_set_style_pad_hor(
                header,
                page::pixels(page::MARGIN),
                lvgl::LV_STATE_DEFAULT,
            );
            lvgl::lv_obj_set_style_pad_ver(header, page::pixels(page::GAP), lvgl::LV_STATE_DEFAULT);
            let title = tabs::check(lvgl::lv_label_create(header))?;
            lvgl::lv_label_set_text(title, t!(c"first_boot.title").as_ptr());
            lvgl::lv_obj_set_style_text_font(
                title,
                fonts::get_font_large(),
                lvgl::LV_STATE_DEFAULT,
            );
            lvgl::lv_obj_set_flex_grow(title, 1);
            let button = tabs::check(lvgl::lv_button_create(header))?;
            let button_label = tabs::check(lvgl::lv_label_create(button))?;
            lvgl::lv_label_set_text(button_label, t!(c"first_boot.skip").as_ptr());

            let content = plain_container(root)?;
            lvgl::lv_obj_set_flex_grow(content, 1);
            lvgl::lv_obj_set_style_min_height(
                content,
                page::pixels(SHORTEST_STEP),
                lvgl::LV_STATE_DEFAULT,
            );
            page::set_up(content);
            lvgl::lv_obj_set_style_pad_top(content, 0, lvgl::LV_STATE_DEFAULT);

            (content, button, button_label)
        };

        #[cfg(feature = "network-settings")]
        let step = match station {
            Some((file, capabilities)) => {
                let mut panel = Box::new(WifiPanel::new(page, file, capabilities)?);
                panel.scan_if_radio_on();
                Step::WiFi {
                    panel,
                    refreshed: context.time_manager.monotonic_now(),
                }
            }
            None => time_zone_step(context, page)?,
        };
        #[cfg(not(feature = "network-settings"))]
        let step = time_zone_step(context, page)?;

        drop(guard);
        Ok(Some(Self {
            context,
            graphics_manager,
            window,
            #[cfg(feature = "network-settings")]
            page,
            button,
            button_label,
            confirmed: false,
            step: Some(step),
        }))
    }

    /// Handle the queued events and update the step. This function does not
    /// wait for events: call it repeatedly. Return false when the assistant
    /// closed. The caller must not hold the graphics lock.
    pub async fn run(&mut self) -> bool {
        let mut saved = false;
        loop {
            let progress = {
                let mut guard = self.graphics_manager.lock().await;
                if saved {
                    self.set_confirmed(true);
                }
                self.handle_events(&mut guard)
            };
            match progress {
                Progress::Waiting => return true,
                // The save and the marker can suspend: they run without the
                // graphics lock.
                Progress::Saving => {
                    let Some(Step::TimeZone(section)) = &mut self.step else {
                        return true;
                    };
                    saved = Box::pin(section.save_pending(self.graphics_manager)).await;
                }
                Progress::Closed => {
                    Box::pin(self.complete()).await;
                    return false;
                }
            }
        }
    }

    /// Handle the queued events until one needs an operation that can
    /// suspend. Without such an event, update the step.
    fn handle_events(&mut self, guard: &mut graphics::GraphicsGuard<'_>) -> Progress {
        while let Some(event) = guard
            .with_lvgl(|lvgl| self.window.pop_event(lvgl))
            .ok()
            .flatten()
        {
            if event.code == EventKind::Clicked && event.is_target(self.button) {
                if !self.advance() {
                    return Progress::Closed;
                }
                continue;
            }
            match &mut self.step {
                #[cfg(feature = "network-settings")]
                Some(Step::WiFi { panel, .. }) => panel.handle_event(&event),
                Some(Step::TimeZone(section)) => {
                    section.handle_event(&event);
                    if section.has_pending_save() {
                        return Progress::Saving;
                    }
                }
                None => {}
            }
        }
        self.refresh();
        Progress::Waiting
    }

    /// Show the next step. Return false after the last step. The caller holds
    /// the graphics lock.
    fn advance(&mut self) -> bool {
        match &self.step {
            #[cfg(feature = "network-settings")]
            Some(Step::WiFi { .. }) => {
                // Clear the password before its widgets go.
                self.step = None;
                // SAFETY: the page is live and the lock is held.
                unsafe { lvgl::lv_obj_clean(self.page) };
                self.set_confirmed(false);
                match time_zone_step(self.context, self.page) {
                    Ok(step) => {
                        self.step = Some(step);
                        true
                    }
                    Err(error) => {
                        log::error!("First boot: cannot show the time zone: {error:?}");
                        false
                    }
                }
            }
            _ => false,
        }
    }

    /// Update the step. The caller holds the graphics lock.
    fn refresh(&mut self) {
        match &mut self.step {
            #[cfg(feature = "network-settings")]
            Some(Step::WiFi { panel, refreshed }) => {
                let now = self.context.time_manager.monotonic_now();
                if now - *refreshed >= WIFI_REFRESH_INTERVAL {
                    *refreshed = now;
                    panel.refresh();
                    let connected = panel.is_connected();
                    self.set_confirmed(connected);
                }
            }
            Some(Step::TimeZone(section)) => section.refresh(),
            None => {}
        }
    }

    /// Change the button between "skip" and "continue". The caller holds the
    /// graphics lock.
    fn set_confirmed(&mut self, confirmed: bool) {
        if self.confirmed == confirmed {
            return;
        }
        self.confirmed = confirmed;
        let text = match (&self.step, confirmed) {
            (_, false) => t!(c"first_boot.skip"),
            (Some(Step::TimeZone(_)), true) => t!(c"first_boot.finish"),
            (_, true) => t!(c"first_boot.next"),
        };
        // SAFETY: the label is live and the caller holds the graphics lock.
        unsafe { lvgl::lv_label_set_text(self.button_label, text.as_ptr()) };
    }

    /// Write the marker, so that the assistant does not open again.
    async fn complete(&self) {
        let task = self
            .context
            .task_manager
            .get_current_task_identifier()
            .await;
        if let Err(error) = File::write_to_path(
            self.context.virtual_file_system,
            task,
            FIRST_BOOT_MARKER_PATH,
            b"done",
        )
        .await
        {
            log::warning!("First boot: cannot write the marker: {error:?}");
        }
    }
}

// The Wi-Fi panel clears its password input when it drops. Release it under
// the graphics lock before OwnedWindow deletes its parent tree.
#[cfg(feature = "network-settings")]
impl Drop for FirstBootAssistant {
    fn drop(&mut self) {
        let _lock = xila::task::block_on(self.graphics_manager.lock());
        self.step = None;
    }
}

/// A container as wide as its parent and as tall as its content, on the
/// background of the page. The caller holds the graphics lock.
unsafe fn plain_container(parent: *mut lvgl::lv_obj_t) -> Result<*mut lvgl::lv_obj_t> {
    unsafe {
        let container = tabs::check(lvgl::lv_obj_create(parent))?;
        lvgl::lv_obj_set_size(container, lvgl::lv_pct(100), lvgl::LV_SIZE_CONTENT);
        flatten(container);
        Ok(container)
    }
}

/// Remove the card look of a container. The caller holds the graphics lock.
unsafe fn flatten(container: *mut lvgl::lv_obj_t) {
    unsafe {
        theme::set_surface(container, theme::Surface::Background);
        lvgl::lv_obj_set_style_border_width(container, 0, lvgl::LV_STATE_DEFAULT);
        lvgl::lv_obj_set_style_radius(container, 0, lvgl::LV_STATE_DEFAULT);
    }
}

/// Build the time zone section in the live, empty `page`. The caller holds the
/// graphics lock.
fn time_zone_step(context: &'static ExecutableContext, page: *mut lvgl::lv_obj_t) -> Result<Step> {
    let mut section = Box::new(TimeZoneSection::new(context));
    // SAFETY: the caller passes a live page under the graphics lock.
    unsafe {
        section.create_ui(page, true)?;
        // The section is the whole page, so it needs no card.
        let card = lvgl::lv_obj_get_child(page, -1);
        flatten(card);
        lvgl::lv_obj_set_style_pad_all(card, 0, lvgl::LV_STATE_DEFAULT);
    }
    Ok(Step::TimeZone(section))
}

/// The first Wi-Fi interface that can join a network. The interfaces after it
/// are not read.
#[cfg(feature = "network-settings")]
async fn find_station(
    context: &'static ExecutableContext,
) -> Result<Option<(File<'static>, device::wifi::WifiCapabilities)>> {
    let file_system = context.virtual_file_system;
    let task = context.task_manager.get_current_task_identifier().await;
    let mut directory = Directory::open(file_system, task, Path::NETWORK_DEVICES).await?;
    while let Some(entry) = directory.read().await? {
        if entry.name == "." || entry.name == ".." {
            continue;
        }
        // A broken interface, or one that the user cannot change, must not hide a
        // good one.
        let Ok(mut file) =
            tabs::network::open_interface(file_system, &entry.name, AccessFlags::READ_WRITE).await
        else {
            continue;
        };
        if let Ok(Some(capabilities)) = station_capabilities(&mut file).await {
            return Ok(Some((file, capabilities)));
        }
    }
    Ok(None)
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) mod tests {
    use super::*;
    use xila::users::UserIdentifier;

    async fn click(assistant: &FirstBootAssistant) {
        let _guard = assistant.graphics_manager.lock().await;
        unsafe {
            lvgl::lv_obj_send_event(
                assistant.button,
                lvgl::lv_event_code_t_LV_EVENT_CLICKED,
                core::ptr::null_mut(),
            );
        }
    }

    async fn label(assistant: &FirstBootAssistant) -> alloc::ffi::CString {
        let _guard = assistant.graphics_manager.lock().await;
        unsafe { core::ffi::CStr::from_ptr(lvgl::lv_label_get_text(assistant.button_label)).into() }
    }

    async fn exists(context: &'static ExecutableContext, path: &str) -> bool {
        context
            .virtual_file_system
            .get_statistics(&path)
            .await
            .is_ok()
    }

    /// Walk the two steps with the Wi-Fi interface that the Wi-Fi panel test
    /// mounted and left connected.
    pub(crate) async fn exercise_ui(
        context: &'static ExecutableContext,
        graphics: &'static graphics::Manager,
    ) {
        let task = context.task_manager.get_current_task_identifier().await;
        context
            .task_manager
            .set_user(task, UserIdentifier::ROOT)
            .unwrap();
        assert!(!exists(context, FIRST_BOOT_MARKER_PATH).await);

        #[cfg(feature = "network-settings")]
        {
            // The assistant configures an interface only for a user who can
            // change it. The first account is in the group of the node.
            crate::tabs::network::tests::restrict_changes(context, "/devices/network/wlan0").await;
            let administrator = context
                .users_manager
                .get_user_identifier("administrator")
                .unwrap();
            let guest = crate::tabs::network::tests::add_guest(context);
            for (user, found) in [
                (administrator, true),
                (guest, false),
                (UserIdentifier::ROOT, true),
            ] {
                context.task_manager.set_user(task, user).unwrap();
                assert_eq!(find_station(context).await.unwrap().is_some(), found);
            }

            // A drop during the Wi-Fi step takes the graphics lock by itself.
            let assistant = FirstBootAssistant::open(context).await.unwrap().unwrap();
            assert!(matches!(assistant.step, Some(Step::WiFi { .. })));
            drop(assistant);
            assert!(graphics.try_lock().is_some());
        }

        let mut assistant = FirstBootAssistant::open(context).await.unwrap().unwrap();
        {
            // A window that is lower than the header keeps room for the step.
            let _guard = graphics.lock().await;
            let window = assistant.window.as_object();
            unsafe {
                lvgl::lv_obj_set_height(window, 40);
                lvgl::lv_obj_update_layout(window);
                let step = lvgl::lv_obj_get_child(window, 1);
                assert!(lvgl::lv_obj_get_height(step) >= page::pixels(SHORTEST_STEP));
                lvgl::lv_obj_set_height(window, lvgl::lv_pct(100));
            }
        }
        #[cfg(feature = "network-settings")]
        {
            xila::task::sleep(WIFI_REFRESH_INTERVAL).await;
            assert!(assistant.run().await);
            assert_eq!(label(&assistant).await.as_c_str(), t!(c"first_boot.next"));
            click(&assistant).await;
            assert!(assistant.run().await);
        }
        assert!(matches!(assistant.step, Some(Step::TimeZone(_))));
        assert_eq!(label(&assistant).await.as_c_str(), t!(c"first_boot.skip"));

        {
            let _guard = graphics.lock().await;
            let window = assistant.window.as_object();
            let Some(Step::TimeZone(section)) = &mut assistant.step else {
                unreachable!();
            };
            section.request_save(None, "JST-9".into());
            // A save follows the event that asks for it: send one.
            unsafe {
                lvgl::lv_obj_send_event(
                    window,
                    lvgl::lv_event_code_t_LV_EVENT_CLICKED,
                    core::ptr::null_mut(),
                );
            }
        }
        assert!(assistant.run().await);
        assert_eq!(label(&assistant).await.as_c_str(), t!(c"first_boot.finish"));
        assert_eq!(
            xila::local_time::read(context.virtual_file_system, task)
                .await
                .unwrap()
                .time_zone_string(),
            "JST-9"
        );

        assert!(!exists(context, FIRST_BOOT_MARKER_PATH).await);
        click(&assistant).await;
        assert!(!assistant.run().await);
        drop(assistant);
        assert!(exists(context, FIRST_BOOT_MARKER_PATH).await);
        assert!(FirstBootAssistant::open(context).await.unwrap().is_none());
    }
}
