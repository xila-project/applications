use alloc::string::String;
use xila::file_system::Kind;
use xila::graphics::OwnedWindow;
use xila::graphics::{
    self, EventKind,
    color::palette::{self, Hue},
    lvgl,
};
use xila::task;
use xila::users::UserIdentifier;

use crate::error::Result;
#[cfg(feature = "network-settings")]
use crate::tabs::NetworkTab;
use crate::tabs::{AboutTab, AppearanceTab, GeneralTab, PasswordTab, Tab};

const TAB_COUNT: usize = 4 + cfg!(feature = "network-settings") as usize;

pub struct Settings {
    graphics_manager: &'static graphics::Manager,
    window: OwnedWindow,
    tabs: [Tab; TAB_COUNT],
}

#[derive(Clone)]
pub struct FileItem {
    pub name: String,
    pub r#type: Kind,
    pub size: u64,
}

impl Settings {
    pub async fn new(context: &'static xila::executable::ExecutableContext) -> Result<Self> {
        let graphics_manager = graphics::ffi_manager();

        // Read everything before the lock: no await runs under it.
        let tasks = context.task_manager;
        let task = tasks.get_current_task_identifier().await;
        let is_root = tasks.get_user(task) == Ok(UserIdentifier::ROOT);
        let appearance = AppearanceTab::new(context).await;
        let (about, cpu_summary) = AboutTab::new(context).await?;
        let mut tabs = [
            Tab::General(GeneralTab::new(context)),
            Tab::Appearance(appearance),
            Tab::Password(PasswordTab::new(context)),
            #[cfg(feature = "network-settings")]
            Tab::Network(NetworkTab::new(context)),
            Tab::About(about),
        ];

        // `OwnedWindow::drop` queues the window deletion when the lock is
        // busy, so a construction error can drop the window while the guard is
        // held.
        let mut guard = graphics_manager.lock().await;
        let mut window = guard.with_lvgl(|lvgl| graphics_manager.create_window(lvgl))??;

        guard.with_lvgl(|lvgl| {
            window.set_application_name(lvgl, "Settings");
            window.set_icon(lvgl, "Se", WINDOW_ICON_COLOR)
        })?;

        // Flatten window chrome so the tabview fills the window edge-to-edge
        unsafe {
            let window = window.as_object();
            lvgl::lv_obj_set_style_pad_all(window, 0, lvgl::LV_STATE_DEFAULT);
            lvgl::lv_obj_set_layout(window, lvgl::lv_layout_t_LV_LAYOUT_FLEX);
            lvgl::lv_obj_set_flex_flow(window, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_COLUMN);
        }

        // Create tabview
        let tabview = unsafe {
            let tabview = lvgl::lv_tabview_create(window.as_object());

            if tabview.is_null() {
                return Err(crate::error::Error::FailedToCreateUiElement);
            }

            lvgl::lv_obj_set_size(tabview, lvgl::lv_pct(100), lvgl::lv_pct(100));
            lvgl::lv_obj_set_flex_grow(tabview, 1);

            crate::tabs::disable_tab_swipe(tabview);

            // The tab bar and the cards of a page have the same margin.
            let margin = graphics::page::pixels(graphics::page::MARGIN);
            lvgl::lv_obj_set_style_pad_hor(tabview, 0, lvgl::LV_STATE_DEFAULT);
            let bar = lvgl::lv_tabview_get_tab_bar(tabview);
            lvgl::lv_obj_set_style_margin_left(bar, margin, lvgl::LV_STATE_DEFAULT);
            lvgl::lv_obj_set_style_margin_right(bar, margin, lvgl::LV_STATE_DEFAULT);

            tabview
        };

        // Create tabs
        for tab in &mut tabs {
            tab.create_ui(tabview, is_root, &cpu_summary)?;
        }

        // Adding a tab makes the bar as wide as its buttons, so set the width
        // after the last tab. The width includes the margins. The buttons share
        // the free width, and long names scroll inside the bar.
        // SAFETY: the tab view is live, and the guard holds the lock.
        unsafe {
            let bar = lvgl::lv_tabview_get_tab_bar(tabview);
            lvgl::lv_obj_set_width(bar, lvgl::lv_pct(100));
            for index in 0..lvgl::lv_obj_get_child_count(bar) {
                let button = lvgl::lv_obj_get_child(bar, index as i32);
                lvgl::lv_obj_set_flex_grow(button, 1);
                lvgl::lv_obj_set_style_min_width(
                    button,
                    lvgl::LV_SIZE_CONTENT,
                    lvgl::LV_STATE_DEFAULT,
                );
                // Narrow padding lets the usual tabs fit in 480 pixels.
                lvgl::lv_obj_set_style_pad_hor(
                    button,
                    graphics::page::pixels(graphics::page::GAP),
                    lvgl::LV_STATE_DEFAULT,
                );
            }
        }

        let manager = Self {
            graphics_manager,
            window,
            tabs,
        };

        Ok(manager)
    }

    pub async fn handle_events(&mut self) -> bool {
        // Handlers record the work that can suspend, such as a file write.
        // It runs after the graphics lock is released, before the next event.
        // The window and its widgets belong to `self`, so they stay live.
        loop {
            {
                let mut guard = self.graphics_manager.lock().await;
                let Some(event) = guard
                    .with_lvgl(|lvgl| self.window.pop_event(lvgl))
                    .ok()
                    .flatten()
                else {
                    break;
                };
                // Logique de filtrage spécifique à Settings
                if (event.code == EventKind::Delete || event.code == EventKind::CloseRequested)
                    && event.is_target(self.window.as_object())
                {
                    return false;
                }

                for tab in &mut self.tabs {
                    if tab.handle_event(&event) {
                        break;
                    }
                }
            }
            for tab in &mut self.tabs {
                if tab.run_pending(self.graphics_manager).await {
                    return false;
                }
            }
        }

        let mut refresh_interval = None;
        for tab in &mut self.tabs {
            match tab {
                #[cfg(feature = "network-settings")]
                Tab::Network(network) => {
                    network.refresh(self.graphics_manager).await;
                    if network.needs_refresh() {
                        refresh_interval = Some(core::time::Duration::from_millis(250));
                    }
                }
                // The local time preview changes every second.
                Tab::General(general) => {
                    let _guard = self.graphics_manager.lock().await;
                    if general.is_active() {
                        general.refresh();
                        refresh_interval.get_or_insert(core::time::Duration::from_secs(1));
                    }
                }
                #[cfg(feature = "package-upgrade-count")]
                Tab::About(about) => {
                    let _guard = self.graphics_manager.lock().await;
                    about.upgrades.update();
                }
                _ => {}
            }
        }

        // The window keeps the last waker, so only an event before the first
        // registration wakes nothing: register, then check the queue. The check
        // is skipped when another task holds the lock. Such an event then waits
        // for the next wake.
        let events = task::suspend(|ctx| {
            self.window.register_waker(ctx.waker());
            if let Some(mut guard) = self.graphics_manager.try_lock() {
                let pending = guard
                    .with_lvgl(|lvgl| self.window.peek_event(lvgl))
                    .unwrap_or(None)
                    .is_some();
                drop(guard);
                if pending {
                    ctx.waker().wake_by_ref();
                }
            }
        });
        let wait = async {
            if let Some(interval) = refresh_interval {
                embassy_futures::select::select(events, task::sleep(interval)).await;
            } else {
                events.await;
            }
        };
        #[cfg(feature = "package-upgrade-count")]
        for tab in &mut self.tabs {
            if let Tab::About(about) = tab {
                about.upgrades.wait(self.graphics_manager, wait).await;
                return true;
            }
        }
        wait.await;

        true
    }
}

// Interface panels own widgets and ephemeral password inputs. Release them
// under the graphics lock before OwnedWindow deletes their parent tree.
#[cfg(feature = "network-settings")]
impl Drop for Settings {
    fn drop(&mut self) {
        let _lock = task::block_on(self.graphics_manager.lock());
        for tab in &mut self.tabs {
            if let Tab::Network(network) = tab {
                network.close_panel();
            }
        }
    }
}

const WINDOW_ICON_COLOR: graphics::color::Color = palette::get(Hue::Grey, palette::Tone::MAIN);

#[cfg(all(test, target_os = "linux"))]
pub(crate) mod tests {
    use super::*;
    use core::{
        future::Future,
        task::{Context, Poll},
    };
    use xila::{
        file_system::{DirectBaseOperations, DirectCharacterDevice, MountOperations},
        io_error,
    };

    /// A device that never answers, to suspend the task that uses it.
    struct StalledDevice;
    impl MountOperations for StalledDevice {
        fn unmount(&self) -> io_error::Result<()> {
            Ok(())
        }
    }
    impl DirectCharacterDevice for StalledDevice {}
    impl DirectBaseOperations for StalledDevice {
        fn read(&self, _: &mut Context<'_>, _: &mut [u8], _: u64) -> Poll<io_error::Result<usize>> {
            Poll::Pending
        }
        fn write(&self, _: &mut Context<'_>, _: &[u8], _: u64) -> Poll<io_error::Result<usize>> {
            Poll::Pending
        }
    }

    /// Destructors take the graphics lock with `block_on`. On the same
    /// executor, that wait never ends if a suspended task holds the lock.
    pub(crate) async fn exercise_suspended_password_change(
        context: &'static xila::executable::ExecutableContext,
        graphics: &'static graphics::Manager,
    ) {
        let task = context.task_manager.get_current_task_identifier().await;
        context
            .task_manager
            .set_user(task, UserIdentifier::ROOT)
            .unwrap();
        let file_system = context.virtual_file_system;
        // The password change reads the account record of the user.
        let record = "/system/accounts/users/root";
        let backup = "/system/accounts/root-test-backup";
        let mut settings = Settings::new(context).await.unwrap();
        // The built-in root user can exist without a file.
        let has_record = match file_system.rename(task, &record, &backup).await {
            Ok(()) => true,
            Err(io_error::Kind::NotFound) => false,
            Err(error) => panic!("Failed to save the root account record: {error:?}"),
        };
        file_system
            .mount_character_device(task, record, StalledDevice)
            .await
            .unwrap();
        {
            let _guard = graphics.lock().await;
            for tab in &settings.tabs {
                if let Tab::Password(password) = tab {
                    password.submit(c"current", c"replacement");
                }
            }
        }

        {
            let mut events = core::pin::pin!(settings.handle_events());
            for _ in 0..32 {
                let poll =
                    core::future::poll_fn(|context| Poll::Ready(events.as_mut().poll(context)))
                        .await;
                assert!(poll.is_pending(), "the change must wait for the device");
                assert!(
                    graphics.try_lock().is_some(),
                    "a suspended password change must not hold the graphics lock"
                );
            }
        }
        drop(settings);
        file_system.unmount(record, false).await.unwrap();
        if has_record {
            file_system.rename(task, &backup, &record).await.unwrap();
        }
    }
}

#[cfg(test)]
#[test]
fn window_icon_matches_platform_shortcut() {
    // Keep this in sync with Platforms' tools/fs_image/shortcuts/settings.json.
    assert_eq!(
        WINDOW_ICON_COLOR,
        graphics::color::Color::new(158, 158, 158)
    );
}

#[cfg(all(test, target_os = "linux"))]
#[task::test]
async fn tab_bar_and_cards_have_the_same_edges() {
    let standard = testing::initialize(true, false).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    context
        .task_manager
        .set_user(task, xila::users::UserIdentifier::ROOT)
        .unwrap();
    let graphics = graphics::ffi_manager();
    {
        let _guard = graphics.lock().await;
        // SAFETY: the guard holds the lock, and the default display exists.
        unsafe {
            let display = lvgl::lv_display_get_default();
            // All tabs together are wider than this display.
            lvgl::lv_display_set_resolution(display, 320, 240);
            lvgl::lv_display_set_dpi(display, 165);
        }
    }
    let settings = Settings::new(context).await.unwrap();
    let _guard = graphics.lock().await;
    // SAFETY: the guard holds the lock, and `settings` keeps the objects.
    unsafe {
        let window = settings.window.as_object();
        lvgl::lv_obj_update_layout(window);
        let tabview = lvgl::lv_obj_get_child(window, 0);
        let bar = lvgl::lv_tabview_get_tab_bar(tabview);
        let page = lvgl::lv_obj_get_child(lvgl::lv_tabview_get_content(tabview), 0);
        let card = lvgl::lv_obj_get_child(page, 0);
        let edges = |object| {
            let mut area = lvgl::lv_area_t::default();
            lvgl::lv_obj_get_coords(object, &mut area);
            (area.x1, area.x2)
        };
        assert_eq!(edges(bar), edges(card));
        assert!(lvgl::lv_obj_get_scroll_right(bar) > 0);
        assert_eq!(lvgl::lv_obj_get_scroll_right(tabview), 0);
    }
}
