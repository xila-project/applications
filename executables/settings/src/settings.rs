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

        // The guard queues the window deletion when the lock is busy, so a
        // construction error can drop OwnedWindow while the guard is held.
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

            tabview
        };

        // Create tabs
        for tab in &mut tabs {
            tab.create_ui(tabview, is_root, &cpu_summary)?;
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
                _ => {}
            }
        }

        // The atomic waker does not remember a wake that arrived before
        // registration: register it, then check the queue again before
        // returning pending.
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
        if let Some(interval) = refresh_interval {
            embassy_futures::select::select(events, task::sleep(interval)).await;
        } else {
            events.await;
        }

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

    /// A short new password gives a warning and is accepted.
    pub(crate) async fn exercise_short_password(
        context: &'static xila::executable::ExecutableContext,
        graphics: &'static graphics::Manager,
    ) {
        let task = context.task_manager.get_current_task_identifier().await;
        context
            .task_manager
            .set_user(task, UserIdentifier::ROOT)
            .unwrap();
        let authentication_context = xila::authentication::Context {
            virtual_file_system: context.virtual_file_system,
            task_manager: context.task_manager,
            users_manager: context.users_manager,
            task,
        };
        let name = "password-test";
        let user = xila::authentication::user::create_user(
            &authentication_context,
            name,
            "first-password",
            None,
        )
        .await
        .unwrap();
        // Workaround for https://github.com/xila-project/applications/issues/608: a
        // normal user has no access to the account records. Give the test
        // user the directories and the record that a password change uses.
        let file_system = context.virtual_file_system;
        let paths = [
            "/system/accounts",
            "/system/accounts/users",
            "/system/accounts/users/password-test",
        ];
        for path in paths {
            file_system
                .set_ownership(task, &path, Some(user), None)
                .await
                .unwrap();
        }
        context.task_manager.set_user(task, user).unwrap();
        let mut settings = Settings::new(context).await.unwrap();
        let warning = xila::internationalization::t!("password.warnings.short_password");

        for (current, new, warns) in [
            (c"first-password", c"seven77", true),
            (c"seven77", c"eight888", false),
        ] {
            {
                let _guard = graphics.lock().await;
                for tab in &settings.tabs {
                    if let Tab::Password(password) = tab {
                        password.submit(current, new);
                    }
                }
            }
            assert!(settings.handle_events().await);
            {
                let _guard = graphics.lock().await;
                for tab in &settings.tabs {
                    if let Tab::Password(password) = tab {
                        let status = password.status();
                        assert_eq!(status == warning, warns, "{status}");
                    }
                }
            }
            // The new password is set.
            xila::authentication::user::authenticate_user(
                &authentication_context,
                name,
                new.to_str().unwrap(),
            )
            .await
            .unwrap();
        }
        drop(settings);
        context
            .task_manager
            .set_user(task, UserIdentifier::ROOT)
            .unwrap();
        for path in paths {
            file_system
                .set_ownership(task, &path, Some(UserIdentifier::ROOT), None)
                .await
                .unwrap();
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
