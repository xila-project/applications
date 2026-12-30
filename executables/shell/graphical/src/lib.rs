#![no_std]

xila::internationalization::i18n!("locales");

mod desk;
mod error;
mod home;
mod icon;
mod layout;
#[cfg(feature = "session-lock")]
mod lock;
mod login;
#[cfg(feature = "notifications")]
mod notification_queue;
#[cfg(feature = "notifications")]
mod notifications;
mod views;

extern crate alloc;
#[cfg(test)]
extern crate std;

#[cfg(all(
    test,
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
testing_support::instantiate_global_allocator!();

use crate::{desk::Desk, error::Error};
use alloc::{
    boxed::Box,
    string::{String, ToString},
    vec::Vec,
};
use core::num::NonZeroUsize;
use core::time::Duration;
use getargs_derive::GetArgs;
use home::Home;
use layout::Layout;
use login::Login;
use xila::executable::{self, ExecutableTrait, Standard};
use xila::graphics;
use xila::task;
use xila::users::UserIdentifier;

#[cfg(feature = "notifications")]
pub use notification_queue::mount as mount_notifications;
#[doc(hidden)]
pub use views::navigation_height;

#[derive(GetArgs)]
#[command(name = "graphical_shell", about = "Run the graphical shell.", version)]
struct GraphicalShellArguments {
    /// Deprecated. The platform now controls the on-screen keyboard.
    #[arg(short = 'k', long = "show-keyboard")]
    _show_keyboard: bool,
}

pub fn main(
    standard: Standard<'static>,
    arguments: Vec<String>,
) -> impl Future<Output = Result<(), NonZeroUsize>> {
    main_with(standard, arguments, Shell::new)
}

/// This function is not `async`, so that its future does not keep the
/// arguments. The block of the start is free when the shell runs.
fn main_with<F>(
    standard: Standard<'static>,
    arguments: Vec<String>,
    create_shell: impl FnOnce(Standard<'static>) -> F,
) -> impl Future<Output = Result<(), NonZeroUsize>>
where
    F: Future<Output = error::Result<Shell>>,
{
    let start = Box::pin(start(standard, arguments, create_shell));
    async move {
        match start.await? {
            Some(mut shell) => shell.main().await,
            None => Ok(()),
        }
    }
}

/// Read the arguments and create the shell. Return `None` when the arguments
/// ask only for information.
async fn start<F>(
    mut standard: Standard<'static>,
    arguments: Vec<String>,
    create_shell: impl FnOnce(Standard<'static>) -> F,
) -> Result<Option<Shell>, NonZeroUsize>
where
    F: Future<Output = error::Result<Shell>>,
{
    match GraphicalShellArguments::from_args(arguments.iter().map(String::as_str)) {
        Ok(_) => {}
        Err(error) if error.is_help() || error.is_version() => {
            let _ = standard
                .out()
                .write_line(error.to_string().as_bytes())
                .await;
            return Ok(None);
        }
        Err(error) => {
            let _ = standard
                .error()
                .write_line(error.to_string().as_bytes())
                .await;
            return Err(NonZeroUsize::new(1).unwrap());
        }
    }

    Ok(Some(create_shell(standard).await?))
}

// Drop input callbacks before their view targets. Layout then moves open
// application windows back to the screen before it deletes the body.
//
// The future of the shell exists as long as the session. It keeps only the state
// of the loop: a step that is rare or short has its state in a heap block of its
// own (decision record 0076).
pub struct Shell {
    context: &'static xila::executable::ExecutableContext,
    running: bool,
    home: Option<Box<Home>>,
    desk: Option<Box<Desk>>,
    login: Option<Box<Login>>,
    /// Drops before the layout, whose objects it hides.
    #[cfg(feature = "session-lock")]
    lock: Option<Box<lock::Lock>>,
    #[cfg(feature = "session-lock")]
    screen_is_off: bool,
    #[cfg(feature = "notifications")]
    notifications: Option<Box<notifications::Notifications>>,
    layout: Layout,
}

pub struct ShellExecutable;

impl ExecutableTrait for ShellExecutable {
    fn main(standard: Standard<'static>, arguments: Vec<String>) -> executable::MainFuture {
        Box::pin(main(standard, arguments))
    }
}

impl Shell {
    pub async fn new(standard: Standard<'static>) -> error::Result<Self> {
        let layout = Layout::new(standard.context);
        // The previous shell ended while the session was locked.
        #[cfg(feature = "session-lock")]
        if let Some(user) = lock::locked_user() {
            let mut shell = Self::with_layout(standard.context, layout.await?);
            #[cfg(feature = "notifications")]
            shell.open_notifications().await;
            shell.cover_session(user).await;
            return Ok(shell);
        }
        let login = Login::new(standard.context);
        Self::new_with(standard, layout, login).await
    }

    async fn new_with(
        standard: Standard<'static>,
        layout: impl core::future::Future<Output = error::Result<Layout>>,
        login: impl core::future::Future<Output = error::Result<Login>>,
    ) -> error::Result<Self> {
        let context = standard.context;
        let layout = layout.await.inspect_err(|error| {
            xila::log::error!("Failed to initialize shell layout: {error:?}")
        })?;
        let login = Box::new(login.await.inspect_err(|error| {
            xila::log::error!("Failed to initialize graphical login: {error:?}")
        })?);

        let mut shell = Self::with_layout(context, layout);
        shell.login = Some(login);
        #[cfg(feature = "notifications")]
        shell.open_notifications().await;
        Ok(shell)
    }

    /// Open the notifications while the shell is root: before the login, or before
    /// the form of a session that is already locked.
    #[cfg(feature = "notifications")]
    async fn open_notifications(&mut self) {
        self.notifications = notifications::Notifications::open(self.context).await;
    }

    fn with_layout(context: &'static xila::executable::ExecutableContext, layout: Layout) -> Self {
        Self {
            context,
            layout,
            desk: None,
            running: true,
            home: None,
            login: None,
            #[cfg(feature = "session-lock")]
            lock: None,
            #[cfg(feature = "session-lock")]
            screen_is_off: false,
            #[cfg(feature = "notifications")]
            notifications: None,
        }
    }

    async fn start_desktop(&mut self) -> error::Result<()> {
        self.login = None;
        let mut desk = Box::new(
            Desk::new(
                self.context,
                self.layout.get_windows_parent(),
                self.layout.title_object(),
            )
            .await?,
        );
        let home = Box::new(Home::new(graphics::ffi_manager(), desk.panels()).await?);
        self.desk = Some(desk);
        self.home = Some(home);
        Ok(())
    }

    #[inline(never)]
    async fn update_login(&mut self, task: task::TaskIdentifier) -> error::Result<()> {
        if let Some(login) = &mut self.login {
            login.event_handler().await;

            if let Some(user) = login.get_logged_user() {
                Box::pin(self.open_session(task, user)).await?;
            }
        }
        Ok(())
    }

    /// Show the next message in an open session. Without a session that the user can
    /// see, close the banner and leave the messages in the queue.
    #[cfg(feature = "notifications")]
    fn update_notifications(&mut self, task: task::TaskIdentifier) {
        if let Some(notifications) = &mut self.notifications {
            let is_open = self.desk.is_some();
            #[cfg(feature = "session-lock")]
            let is_open = is_open && self.lock.is_none();
            let user = if is_open {
                self.context.task_manager.get_user(task).ok()
            } else {
                None
            };
            notifications.run(user, self.layout.get_windows_parent());
        }
    }

    /// Replace the login with the desktop of `user`.
    async fn open_session(
        &mut self,
        task: task::TaskIdentifier,
        user: UserIdentifier,
    ) -> error::Result<()> {
        let user_name = self.context.users_manager.get_user_name(user).unwrap();

        graphics::appearance::restore_appearance(
            graphics::ffi_manager(),
            self.context.virtual_file_system,
            task,
        )
        .await;

        self.context
            .task_manager
            .set_environment_variable(task, "User", user_name.as_str())
            .map_err(Error::FailedToSetEnvironmentVariable)?;

        self.start_desktop().await.inspect_err(|error| {
            xila::log::error!("Failed to start the desktop: {error:?}");
        })
    }

    /// Lock the session after the screen turned off, and open it after the
    /// account authenticated.
    #[cfg(feature = "session-lock")]
    #[inline(never)]
    async fn update_lock(&mut self, task: task::TaskIdentifier) -> error::Result<()> {
        let is_off = graphics::ffi_manager().get_screen_state() == graphics::ScreenState::Off;
        let was_off = core::mem::replace(&mut self.screen_is_off, is_off);
        if is_off && !was_off {
            if let Some(lock) = &mut self.lock {
                if let Some(form) = lock.form() {
                    // The next person must not use a password in the field.
                    form.clear_password().await;
                }
            } else if self.desk.is_some() {
                Box::pin(self.lock_session(task)).await;
            }
        }
        if let Some(lock) = &mut self.lock
            && lock.run(self.context).await
        {
            Box::pin(self.unlock_session(task)).await?;
        }
        Ok(())
    }

    /// Lock the session, if its user selected this in Settings.
    #[cfg(feature = "session-lock")]
    async fn lock_session(&mut self, task: task::TaskIdentifier) {
        if let Ok(user) = self.context.task_manager.get_user(task)
            && settings::session_lock_is_enabled(self.context, task).await
        {
            self.cover_session(user).await;
        }
    }

    #[cfg(feature = "session-lock")]
    async fn cover_session(&mut self, user: UserIdentifier) {
        // Without its input callbacks, the shell accepts no gesture and no key.
        self.home = None;
        let mut guard = graphics::ffi_manager().lock().await;
        if let Some(desk) = &mut self.desk {
            desk.set_locked(&mut guard, true);
        }
        // The banner is above the form. Close it before LVGL draws the form.
        #[cfg(feature = "notifications")]
        if let Some(notifications) = &self.notifications {
            notifications.close(&mut guard);
        }
        self.lock = Some(Box::new(lock::Lock::new(&mut guard, &self.layout, user)));
    }

    #[cfg(feature = "session-lock")]
    async fn unlock_session(&mut self, task: task::TaskIdentifier) -> error::Result<()> {
        if let Some(lock) = self.lock.take() {
            lock.release();
        }
        if let Some(desk) = &mut self.desk {
            let home = Home::new(graphics::ffi_manager(), desk.panels()).await?;
            self.home = Some(Box::new(home));
        } else {
            let user = self
                .context
                .task_manager
                .get_user(task)
                .map_err(Error::FailedToSetTaskUser)?;
            self.open_session(task, user).await?;
        }
        if let Some(desk) = &mut self.desk {
            desk.set_locked(&mut graphics::ffi_manager().lock().await, false);
        }
        Ok(())
    }

    pub async fn main(&mut self) -> Result<(), NonZeroUsize> {
        let task_manager = self.context.task_manager;
        let shell_task = task_manager.get_current_task_identifier().await;
        while self.running {
            // Leave the session cooperatively when the supervisor asks.
            if xila::lifecycle::tasks::termination_requested(task_manager, shell_task).await {
                break;
            }
            self.layout.run().await;

            #[cfg(feature = "session-lock")]
            self.update_lock(shell_task).await?;

            self.update_login(shell_task).await?;

            if let (Some(desk), Some(home)) = (&mut self.desk, &mut self.home) {
                desk.run(home).await;
            }

            #[cfg(feature = "notifications")]
            self.update_notifications(shell_task);

            task::sleep(Duration::from_millis(50)).await;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::GraphicalShellArguments;

    #[test]
    fn accepts_legacy_keyboard_arguments() {
        for argument in ["--show-keyboard", "-k"] {
            assert!(GraphicalShellArguments::from_args([argument].into_iter()).is_ok());
        }
    }

    #[test]
    fn help_and_version_are_information_requests() {
        for argument in ["--help", "-h", "--version", "-V"] {
            let error = GraphicalShellArguments::from_args([argument].into_iter())
                .err()
                .unwrap();
            assert!(error.is_help() || error.is_version());
        }
        assert!(GraphicalShellArguments::HELP.contains("Usage: graphical_shell"));
        assert!(GraphicalShellArguments::HELP.contains("--show-keyboard"));
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    mod teardown {
        use alloc::{boxed::Box, vec::Vec};
        use core::{
            ffi::c_void,
            ptr::null_mut,
            task::{Context, Poll},
        };
        use device::screen::{GET_RESOLUTION, Point, SET_DRAWING_AREA, WAS_RESIZED};
        use std::sync::{Mutex, OnceLock};
        use xila::{
            file_system::{
                ControlCommand, ControlCommandIdentifier, DirectBaseOperations,
                DirectCharacterDevice, MountOperations, Size,
            },
            graphics::{self, EventKind, lvgl},
            shared::AnyByLayout,
        };

        use core::{num::NonZeroUsize, time::Duration};

        use crate::{
            Shell,
            error::Error,
            layout::{Layout, LayoutWidget},
            login::Login,
            main_with,
        };
        use xila::task;

        struct HeadlessScreen;
        impl MountOperations for HeadlessScreen {}
        impl DirectCharacterDevice for HeadlessScreen {}
        impl DirectBaseOperations for HeadlessScreen {
            fn read(
                &self,
                _: &mut Context<'_>,
                _: &mut [u8],
                _: Size,
            ) -> Poll<xila::io_error::Result<usize>> {
                Poll::Ready(Err(xila::io_error::Kind::Unsupported))
            }

            fn write(
                &self,
                _: &mut Context<'_>,
                bytes: &[u8],
                _: Size,
            ) -> Poll<xila::io_error::Result<usize>> {
                Poll::Ready(Ok(bytes.len()))
            }

            fn control(
                &self,
                _: &mut Context<'_>,
                command: ControlCommandIdentifier,
                _: &AnyByLayout,
                output: &mut AnyByLayout,
            ) -> Poll<xila::io_error::Result<()>> {
                Poll::Ready(match command {
                    GET_RESOLUTION::IDENTIFIER => GET_RESOLUTION::cast_output(output)
                        .map(|resolution| *resolution = Point::new(320, 240)),
                    WAS_RESIZED::IDENTIFIER => {
                        WAS_RESIZED::cast_output(output).map(|resized| *resized = 0)
                    }
                    SET_DRAWING_AREA::IDENTIFIER => Ok(()),
                    _ => Err(xila::io_error::Kind::Unsupported),
                })
            }
        }

        async fn headless_graphics_manager() -> &'static graphics::Manager {
            static MANAGER: OnceLock<&'static graphics::Manager> = OnceLock::new();
            if let Some(manager) = MANAGER.get() {
                return manager;
            }
            let time = Box::leak(Box::new(
                xila::time::Manager::new(&testing_support::TimeDevice).unwrap(),
            ));
            let manager: &'static graphics::Manager = Box::leak(Box::new(
                graphics::initialize_with_input_devices(time, &HeadlessScreen, &[], 1024, false)
                    .await,
            ));
            graphics::set_ffi_manager(manager);
            MANAGER.get_or_init(|| manager)
        }

        static EVENT_LOG: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

        unsafe extern "C" fn log_event(event: *mut lvgl::lv_event_t) {
            let tag = unsafe { *(lvgl::lv_event_get_user_data(event) as *const &'static str) };
            EVENT_LOG.lock().unwrap().push(tag);
        }

        unsafe fn attach_probe(
            object: *mut lvgl::lv_obj_t,
            code: lvgl::lv_event_code_t,
            tag: &'static &'static str,
        ) {
            unsafe {
                lvgl::lv_obj_add_event_cb(
                    object,
                    Some(log_event),
                    code,
                    (tag as *const &'static str).cast_mut().cast::<c_void>(),
                );
            }
        }

        /// Run `check` on desk views of the given size with `names` as shortcuts.
        async fn with_desk(
            width: i32,
            height: i32,
            names: &[&str],
            check: impl FnOnce(&crate::views::Views),
        ) {
            use crate::{
                desk::ShortcutEntry,
                views::{Grid, Views},
            };

            let _standard = testing::initialize(false, false).await;
            let manager = headless_graphics_manager().await;
            let mut guard = manager.lock().await;
            // SAFETY: the guard holds the lock until the views are deleted.
            unsafe {
                let parent = lvgl::lv_obj_create(lvgl::lv_screen_active());
                lvgl::lv_obj_remove_style_all(parent);
                lvgl::lv_obj_set_size(parent, width, height);
                let mut views = Views::new(parent, &mut guard).unwrap();
                lvgl::lv_obj_update_layout(parent);
                let entries = names
                    .iter()
                    .map(|name| ShortcutEntry {
                        path: (*name).into(),
                        name: (*name).into(),
                        icon: "Ab".into(),
                        color: xila::graphics::color::Color::WHITE,
                    })
                    .collect();
                let mut paths = Vec::new();
                let grid = Grid::for_desk(views.panels.root);
                views.build_pages(grid, entries, &mut paths).unwrap();
                lvgl::lv_obj_update_layout(parent);
                check(&views);
                views.delete(&mut guard);
                lvgl::lv_obj_delete(parent);
            }
        }

        fn area(object: *mut lvgl::lv_obj_t) -> lvgl::lv_area_t {
            let mut area = lvgl::lv_area_t::default();
            // SAFETY: the tests pass live objects and hold the graphics lock.
            unsafe { lvgl::lv_obj_get_coords(object, &mut area) };
            area
        }

        /// The shell keeps this future as long as the session, so a rare or short
        /// step must not set its size. The largest step is the start.
        #[task::test]
        async fn the_future_of_the_shell_does_not_contain_the_rare_steps() {
            let standard = testing::initialize(false, false).await;
            let future = crate::main(standard, Vec::new());
            let size = size_of_val(&future);
            assert!(size <= 1024, "{size} bytes");
        }

        #[task::test]
        async fn tiny_desk_shows_the_whole_name_of_a_shortcut() {
            with_desk(128, 32, &["Name"], |views| unsafe {
                let page = lvgl::lv_obj_get_child(views.panels.pages, 0);
                let tile = lvgl::lv_obj_get_child(page, 0);
                let name = lvgl::lv_obj_get_child(tile, -1);
                assert!(area(name).y1 >= area(page).y1);
                assert!(area(name).y2 <= area(page).y2);
            })
            .await;
        }

        #[task::test]
        async fn empty_strip_does_not_take_taps_from_the_last_row() {
            let names = [
                "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p",
            ];
            // The height of a tile follows the line height of the font.
            let mut height = 0;
            with_desk(320, 480, &names, |views| unsafe {
                let page = lvgl::lv_obj_get_child(views.panels.pages, 0);
                let row = lvgl::lv_obj_get_height(lvgl::lv_obj_get_child(page, 0));
                // The strip and two rows with no free space: without icons,
                // the rows spread and the last one covers the strip.
                let pixels = crate::home::Metrics::pixels;
                height = pixels(56) + 2 * (row + pixels(4));
            })
            .await;
            with_desk(320, height, &names, |views| unsafe {
                let page = lvgl::lv_obj_get_child(views.panels.pages, 0);
                let tile = lvgl::lv_obj_get_child(page, -1);
                let strip = area(views.panels.strip);
                assert!(area(tile).y2 > strip.y1, "the strip overlaps the last row");
                let mut point = lvgl::lv_point_t {
                    x: (area(tile).x1 + area(tile).x2) / 2,
                    y: area(tile).y2,
                };
                assert_eq!(
                    lvgl::lv_indev_search_obj(views.panels.root, &mut point),
                    tile
                );
            })
            .await;
        }

        #[task::test]
        async fn shortcut_with_an_unusable_name_does_not_break_the_grid() {
            let names = ["a", "b", "c", "d", "e\0", "f"];
            with_desk(200, 240, &names, |views| unsafe {
                let page = lvgl::lv_obj_get_child(views.panels.pages, 0);
                assert_eq!(lvgl::lv_obj_get_child_count(page), 5);
                let first = lvgl::lv_obj_get_child(page, 0);
                let last = lvgl::lv_obj_get_child(page, -1);
                assert!(area(last).y1 > area(first).y2, "the rows are apart");
            })
            .await;
        }

        #[task::test]
        async fn dialog_restores_keypad_focus_to_the_live_shell_group() {
            use graphics::modal_dialog::{Dialog, DialogOptions, DialogStatus};

            let standard = testing::initialize(false, false).await;
            let manager = headless_graphics_manager().await;
            let keypad = manager
                .with_lvgl(|_| {
                    // SAFETY: the session protects the test-owned input device.
                    unsafe {
                        let keypad = lvgl::lv_indev_create();
                        assert!(!keypad.is_null());
                        lvgl::lv_indev_set_type(keypad, lvgl::lv_indev_type_t_LV_INDEV_TYPE_KEYPAD);
                        lvgl::lv_indev_enable(keypad, false);
                        Ok(keypad)
                    }
                })
                .await
                .unwrap();

            let mut shell = Shell::new(standard).await.unwrap();
            shell.start_desktop().await.unwrap();
            let options = || DialogOptions {
                title: c"Dialog",
                message: c"Close this dialog.",
                buttons: &[c"Close"],
                destructive: false,
            };
            let (dialog, modal_group) = manager
                .with_lvgl(|session| {
                    // SAFETY: the shell lives through this operation. The screen
                    // owns the dialog so it can also outlive the shell.
                    unsafe {
                        let screen = manager.get_current_screen(session)?;
                        let shell_group = lvgl::lv_indev_get_group(keypad);
                        assert!(!shell_group.is_null());
                        assert_ne!(shell_group, lvgl::lv_group_get_default());

                        let mut dialog = Dialog::create(session, screen, options())?;
                        assert_ne!(lvgl::lv_indev_get_group(keypad), shell_group);
                        let backdrop = lvgl::lv_obj_get_child(screen, -1);
                        let message_box = lvgl::lv_obj_get_child(backdrop, 0);
                        let button =
                            lvgl::lv_obj_get_child(lvgl::lv_msgbox_get_footer(message_box), 0);
                        assert!(!button.is_null());
                        lvgl::lv_obj_send_event(
                            button,
                            lvgl::lv_event_code_t_LV_EVENT_CLICKED,
                            null_mut(),
                        );
                        assert_eq!(dialog.get_status(session), DialogStatus::Button(0));
                        assert_eq!(lvgl::lv_indev_get_group(keypad), shell_group);
                        dialog.reset(session, options())?;
                        Ok((dialog, lvgl::lv_indev_get_group(keypad)))
                    }
                })
                .await
                .unwrap();

            drop(shell);

            manager
                .with_lvgl(|session| {
                    // SAFETY: the keypad stays live until the test deletes it.
                    unsafe {
                        assert_eq!(lvgl::lv_indev_get_group(keypad), modal_group);
                        dialog.delete(session);
                        assert_eq!(
                            lvgl::lv_indev_get_group(keypad),
                            lvgl::lv_group_get_default()
                        );
                        lvgl::lv_indev_delete(keypad);
                    }
                    Ok(())
                })
                .await
                .unwrap();
        }

        /// The first accepted key, click or gesture stays until the desk takes it.
        mod pending_action {
            use super::*;
            use crate::{
                home::Home,
                views::{FULL, MOTION_DURATION, Panels, card_offset, visible},
            };
            use graphics::input::{Key, State};

            /// A shell that shows the overview of two windows.
            struct Overview {
                shell: Shell,
                manager: &'static graphics::Manager,
                /// The window of the first card, which has the focus.
                first: graphics::OwnedWindow,
                second: graphics::OwnedWindow,
                keypad: *mut lvgl::lv_indev_t,
                pointer: *mut lvgl::lv_indev_t,
            }

            impl Overview {
                async fn new() -> Self {
                    let standard = testing::initialize(false, false).await;
                    let manager = headless_graphics_manager().await;
                    let mut shell = Shell::new(standard).await.unwrap();
                    shell.start_desktop().await.unwrap();
                    let create = || manager.with_lvgl(|lvgl| manager.create_window(lvgl));
                    let second = create().await.unwrap();
                    let first = create().await.unwrap();
                    let (mut keypad, mut pointer) = (null_mut(), null_mut());
                    manager
                        .lock_function_sync(|| {
                            // SAFETY: the manager owns both injected input devices.
                            unsafe {
                                let mut device = lvgl::lv_indev_get_next(null_mut());
                                while !device.is_null() {
                                    match lvgl::lv_indev_get_type(device) {
                                        lvgl::lv_indev_type_t_LV_INDEV_TYPE_KEYPAD => {
                                            keypad = device
                                        }
                                        lvgl::lv_indev_type_t_LV_INDEV_TYPE_POINTER => {
                                            pointer = device
                                        }
                                        _ => {}
                                    }
                                    device = lvgl::lv_indev_get_next(device);
                                }
                            }
                            Ok(())
                        })
                        .unwrap();
                    assert!(!keypad.is_null() && !pointer.is_null());
                    let mut overview = Self {
                        shell,
                        manager,
                        first,
                        second,
                        keypad,
                        pointer,
                    };
                    overview.press(Key::End).await;
                    overview.settle().await;
                    assert_eq!(overview.panels(|panels| panels.pull), FULL);
                    overview
                }

                /// Deliver the injected input in one graphics update.
                fn read(&self) {
                    self.manager
                        .lock_function_sync(|| {
                            // SAFETY: the lock covers the devices and their callbacks.
                            unsafe {
                                lvgl::lv_indev_read(self.keypad);
                                lvgl::lv_indev_read(self.pointer);
                            }
                            Ok(())
                        })
                        .unwrap();
                }

                async fn press(&mut self, key: Key) {
                    self.manager.inject_key_press(key).await.unwrap();
                    self.read();
                }

                /// Run the timers and the animations of LVGL, not the desk.
                async fn advance(&self, milliseconds: u32) {
                    task::sleep(Duration::from_millis(milliseconds.into())).await;
                    self.manager
                        .lock_function_sync(|| {
                            // SAFETY: the lock covers the timer callbacks.
                            unsafe { lvgl::lv_timer_handler() };
                            Ok(())
                        })
                        .unwrap();
                }

                /// Let the desk take the pending action, then end the motion.
                async fn settle(&mut self) {
                    let desk = self.shell.desk.as_mut().unwrap();
                    let home: &mut Home = self.shell.home.as_mut().unwrap();
                    desk.run(home).await;
                    self.advance(2 * MOTION_DURATION).await;
                    let desk = self.shell.desk.as_mut().unwrap();
                    let home: &mut Home = self.shell.home.as_mut().unwrap();
                    desk.run(home).await;
                }

                fn panels<T>(&mut self, read: impl FnOnce(&Panels) -> T) -> T {
                    let panels = self.shell.desk.as_mut().unwrap().panels();
                    self.manager
                        // SAFETY: the lock covers the panels of the live desk.
                        .lock_function_sync(|| Ok(read(unsafe { &*panels })))
                        .unwrap()
                }

                /// The card of a window: 0 is the first window.
                fn card(&mut self, index: i32) -> *mut lvgl::lv_obj_t {
                    // SAFETY: the overview owns one card for each window.
                    self.panels(|panels| unsafe { lvgl::lv_obj_get_child(panels.cards, index) })
                }

                /// A point on the part of an object that the display shows.
                fn point_on(&self, object: *mut lvgl::lv_obj_t) -> Point {
                    self.manager
                        .lock_function_sync(|| {
                            // SAFETY: the object is live under the lock.
                            unsafe {
                                lvgl::lv_obj_update_layout(object);
                                let mut area = lvgl::lv_area_t::default();
                                lvgl::lv_obj_get_coords(object, &mut area);
                                let right = area.x2.min(319);
                                Ok(Point::new(
                                    ((area.x1.max(0) + right) / 2) as i16,
                                    ((area.y1 + area.y2) / 2) as i16,
                                ))
                            }
                        })
                        .unwrap()
                }

                /// Press, accept `key` during the gesture, and move.
                async fn drag(&mut self, from: Point, key: Key, to: Point) {
                    self.manager.inject_pointer_move(from).await.unwrap();
                    self.manager
                        .inject_pointer_button(State::Pressed)
                        .await
                        .unwrap();
                    self.read();
                    self.manager.inject_key_press(key).await.unwrap();
                    self.manager.inject_pointer_move(to).await.unwrap();
                    self.read();
                    self.advance(2 * lvgl::LV_DEF_REFR_PERIOD).await;
                }

                async fn release(&self) {
                    self.manager
                        .inject_pointer_button(State::Released)
                        .await
                        .unwrap();
                    self.read();
                    // A timer of the shell sees the release and starts the motion.
                    self.advance(2 * lvgl::LV_DEF_REFR_PERIOD).await;
                    self.advance(2 * MOTION_DURATION).await;
                }

                /// Whether the first and the second window received a close request.
                async fn close_requests(&mut self) -> (bool, bool) {
                    let (first, second) = (&mut self.first, &mut self.second);
                    self.manager
                        .with_lvgl(|lvgl| {
                            let mut requested = |window: &mut graphics::OwnedWindow| {
                                core::iter::from_fn(|| window.pop_event(lvgl))
                                    .filter(|event| event.code == EventKind::CloseRequested)
                                    .count()
                                    > 0
                            };
                            Ok((requested(first), requested(second)))
                        })
                        .await
                        .unwrap()
                }

                /// Whether the display shows the first and the second window.
                fn shown(&self) -> (bool, bool) {
                    self.manager
                        .lock_function_sync(|| {
                            // SAFETY: both windows are live under the lock.
                            unsafe {
                                Ok((
                                    visible(self.first.as_object()),
                                    visible(self.second.as_object()),
                                ))
                            }
                        })
                        .unwrap()
                }

                /// Accept `key`, then click the second card before the desk runs.
                async fn press_then_click_second_card(&mut self, key: Key) {
                    let card = self.card(1);
                    let target = self.point_on(card);
                    self.manager.inject_key_press(key).await.unwrap();
                    self.manager.inject_pointer_click(target).await.unwrap();
                    self.read();
                    self.manager
                        .lock_function_sync(|| {
                            // SAFETY: the cards and their group are live.
                            let focused =
                                unsafe { lvgl::lv_group_get_focused(lvgl::lv_obj_get_group(card)) };
                            assert_eq!(focused, card, "The click must move the focus");
                            Ok(())
                        })
                        .unwrap();
                    self.settle().await;
                }
            }

            #[task::test]
            async fn a_click_after_backspace_closes_the_first_window() {
                let mut overview = Overview::new().await;

                overview.press_then_click_second_card(Key::Backspace).await;

                assert_eq!(overview.close_requests().await, (true, false));
                assert_eq!(overview.shown(), (false, false));
            }

            #[task::test]
            async fn a_click_after_enter_opens_the_first_window() {
                let mut overview = Overview::new().await;

                overview.press_then_click_second_card(Key::Enter).await;

                assert_eq!(overview.shown(), (true, false));
            }

            #[task::test]
            async fn a_discarded_swipe_returns_the_overview() {
                let mut overview = Overview::new().await;
                // SAFETY: the overview is live while the desk is.
                let header = overview.panels(|panels| unsafe {
                    let mut area = lvgl::lv_area_t::default();
                    lvgl::lv_obj_get_coords(panels.overview, &mut area);
                    Point::new((area.x1 + 8) as i16, (area.y1 + 8) as i16)
                });
                let below = Point::new(header.get_x(), header.get_y() + 120);

                overview.drag(header, Key::Backspace, below).await;
                assert!(overview.panels(|panels| panels.pull) < FULL);
                overview.release().await;

                assert_eq!(overview.panels(|panels| panels.pull), FULL);
                overview.settle().await;
                assert_eq!(overview.close_requests().await, (true, false));
            }

            #[task::test]
            async fn a_discarded_swipe_returns_the_card() {
                let mut overview = Overview::new().await;
                let card = overview.card(0);
                let center = overview.point_on(card);
                let above = Point::new(center.get_x(), center.get_y() - 100);

                overview.drag(center, Key::Right, above).await;
                // SAFETY: the card stays live while its window is open.
                assert!(overview.panels(|_| unsafe { card_offset(card) }) < 0);
                overview.release().await;

                // SAFETY: as above.
                assert_eq!(overview.panels(|_| unsafe { card_offset(card) }), 0);
                overview.settle().await;
                assert_eq!(overview.close_requests().await, (false, false));
            }

            #[task::test]
            async fn a_discarded_lift_returns_the_window() {
                let mut overview = Overview::new().await;
                overview.press(Key::Enter).await;
                overview.settle().await;
                assert_eq!(overview.panels(|panels| panels.lift), 0);

                let edge = Point::new(160, 238);
                let above = Point::new(160, 80);
                overview.drag(edge, Key::Home, above).await;
                assert!(overview.panels(|panels| panels.lift) > 0);
                overview.release().await;

                assert_eq!(overview.panels(|panels| panels.lift), 0);
                overview.settle().await;
                assert_eq!(overview.panels(|panels| panels.lift), FULL);
            }

            #[task::test]
            async fn a_discarded_tap_on_the_home_indicator_keeps_the_first_key() {
                let mut overview = Overview::new().await;
                overview.press(Key::Enter).await;
                overview.settle().await;
                assert_eq!(overview.panels(|panels| panels.lift), 0);

                let pill = overview.panels(|panels| panels.pill);
                let indicator = overview.point_on(pill);
                overview.drag(indicator, Key::End, indicator).await;
                overview.release().await;
                overview.settle().await;

                // The desk action of the tap would hide the overview.
                assert_eq!(overview.panels(|panels| panels.pull), FULL);
            }

            #[task::test]
            async fn an_exit_after_an_accepted_key_returns_the_keypad() {
                let mut overview = Overview::new().await;
                overview.press(Key::Escape).await;
                let Overview {
                    shell,
                    manager,
                    keypad,
                    ..
                } = overview;
                let group = || {
                    manager
                        // SAFETY: the manager owns the keypad.
                        .lock_function_sync(|| Ok(unsafe { lvgl::lv_indev_get_group(keypad) }))
                        .unwrap()
                };
                assert!(group().is_null(), "An accepted key detaches the keypad");

                drop(shell);

                // SAFETY: the applications keep the default group.
                assert_eq!(group(), unsafe { lvgl::lv_group_get_default() });
            }
        }

        #[task::test]
        async fn login_form_that_is_too_high_starts_at_the_top_of_its_window() {
            let standard = testing::initialize(false, false).await;
            let manager = headless_graphics_manager().await;
            let login = Login::new(standard.context).await.unwrap();

            manager
                .lock_function_sync(|| unsafe {
                    let screen = lvgl::lv_screen_active();
                    let window = lvgl::lv_obj_get_child(screen, -1);
                    // The height that the on-screen keyboard leaves.
                    lvgl::lv_obj_set_height(window, 80);
                    lvgl::lv_obj_update_layout(window);
                    assert!(lvgl::lv_obj_get_y(lvgl::lv_obj_get_child(window, 0)) >= 0);
                    Ok(())
                })
                .unwrap();

            drop(login);
        }

        #[task::test]
        async fn shell_teardown_keeps_screen_and_open_application_window_alive() {
            static SCREEN_DELETE: &str = "screen";
            static PILL_DELETE: &str = "pill";
            static DESK_DELETE: &str = "desk";
            static HEADER_DELETE: &str = "header";
            static BODY_DELETE: &str = "body";
            static APP_DELETE: &str = "app";

            let standard = testing::initialize(false, false).await;
            let manager = headless_graphics_manager().await;
            let screen = manager
                .with_lvgl(|lvgl| manager.get_current_screen(lvgl))
                .await
                .unwrap();

            let baseline_screen_events = manager
                .lock_function_sync(|| unsafe {
                    attach_probe(
                        screen,
                        lvgl::lv_event_code_t_LV_EVENT_DELETE,
                        &SCREEN_DELETE,
                    );
                    Ok(lvgl::lv_obj_get_event_count(screen))
                })
                .unwrap();

            let mut shell = Shell::new(standard).await.unwrap();
            shell.start_desktop().await.unwrap();
            let panels = shell.desk.as_mut().unwrap().panels();
            // SAFETY: the desk owns the panels until the shell drops.
            let (desk_window, pill) = unsafe { ((*panels).root, (*panels).pill) };
            let header = shell.layout.header_object();
            let body = shell.layout.body_object();

            // Open an application window while the shell is active.
            let mut app_window = manager
                .with_lvgl(|lvgl| manager.create_window(lvgl))
                .await
                .unwrap();
            let app_window_object = app_window.as_object_mutable();
            let app_textarea = manager
                .lock_function_sync(|| unsafe {
                    assert_eq!(lvgl::lv_obj_get_parent(app_window_object), body);
                    let textarea = lvgl::lv_textarea_create(app_window_object);
                    assert!(!textarea.is_null());

                    attach_probe(pill, lvgl::lv_event_code_t_LV_EVENT_DELETE, &PILL_DELETE);
                    attach_probe(
                        desk_window,
                        lvgl::lv_event_code_t_LV_EVENT_DELETE,
                        &DESK_DELETE,
                    );
                    attach_probe(
                        header,
                        lvgl::lv_event_code_t_LV_EVENT_DELETE,
                        &HEADER_DELETE,
                    );
                    attach_probe(body, lvgl::lv_event_code_t_LV_EVENT_DELETE, &BODY_DELETE);
                    attach_probe(
                        app_window_object,
                        lvgl::lv_event_code_t_LV_EVENT_DELETE,
                        &APP_DELETE,
                    );
                    Ok(textarea)
                })
                .unwrap();

            EVENT_LOG.lock().unwrap().clear();

            // Tear down the shell while the application window stays owned.
            drop(shell);

            assert_eq!(
                EVENT_LOG.lock().unwrap().as_slice(),
                &["pill", "desk", "header", "body"],
                "Shell must drop the pill, its own windows, and layout children in order without freeing the screen or open app windows or dispatching Desk's screen callback"
            );

            manager
                .lock_function_sync(|| unsafe {
                    assert_eq!(lvgl::lv_screen_active(), screen);
                    assert_eq!(lvgl::lv_obj_get_parent(app_window_object), screen);
                    assert!(lvgl::lv_obj_get_event_count(screen) >= baseline_screen_events);

                    // Events bubbling to the screen must not reach freed
                    // Desk handlers.
                    for code in [
                        EventKind::Focused.into_lvgl_code(),
                        EventKind::Defocused.into_lvgl_code(),
                        EventKind::Cancel.into_lvgl_code(),
                    ] {
                        lvgl::lv_obj_send_event(app_textarea, code, null_mut());
                    }
                    let probe_child = lvgl::lv_obj_create(screen);
                    assert!(!probe_child.is_null());
                    lvgl::lv_obj_delete(probe_child);
                    Ok(())
                })
                .unwrap();

            // New windows created after shell teardown go onto the live screen.
            let mut later_window = manager
                .with_lvgl(|lvgl| manager.create_window(lvgl))
                .await
                .unwrap();
            let later_window_object = later_window.as_object_mutable();
            manager
                .lock_function_sync(|| unsafe {
                    assert_eq!(lvgl::lv_obj_get_parent(later_window_object), screen);
                    Ok(())
                })
                .unwrap();
            drop(later_window);

            // Dropping the application's OwnedWindow deletes it once.
            drop(app_window);

            let log = EVENT_LOG.lock().unwrap();
            assert_eq!(log.iter().filter(|&&entry| entry == "app").count(), 1);
            assert_eq!(log.iter().filter(|&&entry| entry == "screen").count(), 0);
            drop(log);

            // Detach the test's own screen probe.
            manager
                .lock_function_sync(|| unsafe {
                    lvgl::lv_obj_remove_event_cb_with_user_data(
                        screen,
                        Some(log_event),
                        (&SCREEN_DELETE as *const &'static str)
                            .cast_mut()
                            .cast::<c_void>(),
                    );
                    Ok(())
                })
                .unwrap();
        }

        #[task::test]
        async fn restarted_shell_adopts_the_windows_left_on_the_screen() {
            let standard = testing::initialize(false, false).await;
            let context = standard.context;
            let manager = headless_graphics_manager().await;
            let screen = manager
                .with_lvgl(|lvgl| manager.get_current_screen(lvgl))
                .await
                .unwrap();

            let first_layout = Layout::new(context).await.unwrap();
            let mut first_window = manager
                .with_lvgl(|lvgl| manager.create_window(lvgl))
                .await
                .unwrap();
            let mut second_window = manager
                .with_lvgl(|lvgl| manager.create_window(lvgl))
                .await
                .unwrap();
            let first_window_object = first_window.as_object_mutable();
            let second_window_object = second_window.as_object_mutable();
            drop(first_layout);

            // A plain object on the screen is not a window and stays there.
            let other_object = manager
                .lock_function_sync(|| unsafe {
                    assert_eq!(lvgl::lv_obj_get_parent(first_window_object), screen);
                    assert_eq!(lvgl::lv_obj_get_parent(second_window_object), screen);
                    let other_object = lvgl::lv_obj_create(screen);
                    assert!(!other_object.is_null());
                    Ok(other_object)
                })
                .unwrap();

            let second_layout = Layout::new(context).await.unwrap();
            let body = second_layout.body_object();
            manager
                .lock_function_sync(|| unsafe {
                    assert_eq!(lvgl::lv_obj_get_parent(first_window_object), body);
                    assert_eq!(lvgl::lv_obj_get_parent(second_window_object), body);
                    assert!(
                        lvgl::lv_obj_get_index(first_window_object)
                            < lvgl::lv_obj_get_index(second_window_object),
                        "adopted windows keep their stacking order"
                    );
                    assert_eq!(lvgl::lv_obj_get_parent(other_object), screen);
                    lvgl::lv_obj_delete(other_object);
                    Ok(())
                })
                .unwrap();
            assert_eq!(
                manager
                    .with_lvgl(|lvgl| manager.get_window_count(lvgl))
                    .await
                    .unwrap(),
                2
            );
            assert_eq!(
                manager
                    .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
                    .await
                    .unwrap(),
                first_window_object as usize,
                "adopted windows are listed in their original activation order"
            );

            drop(second_layout);
            drop(second_window);
            drop(first_window);
        }

        fn run_with_timeout<T: Send + 'static>(
            name: &str,
            timeout: Duration,
            work: impl FnOnce() -> T + Send + 'static,
        ) -> T {
            let (sender, receiver) = std::sync::mpsc::channel();
            let handle = std::thread::spawn(move || {
                let _ = sender.send(work());
            });
            let result = receiver.recv_timeout(timeout).unwrap_or_else(|_| {
                // A deadlocked worker keeps the graphics lock forever, so later
                // tests in this binary would block on it: exit instead of panicking.
                std::eprintln!("{name} hung (likely deadlocked on the graphics lock)");
                std::process::exit(1)
            });
            handle.join().unwrap();
            result
        }

        fn screen_counts(
            manager: &'static graphics::Manager,
            screen: *mut lvgl::lv_obj_t,
        ) -> (u32, u32) {
            manager
                .lock_function_sync(|| unsafe {
                    Ok((
                        lvgl::lv_obj_get_child_count(screen),
                        lvgl::lv_obj_get_event_count(screen),
                    ))
                })
                .unwrap()
        }

        fn screen_style(
            manager: &'static graphics::Manager,
            screen: *mut lvgl::lv_obj_t,
        ) -> (i32, i32, u16, lvgl::lv_flex_flow_t) {
            manager
                .lock_function_sync(|| unsafe {
                    Ok((
                        lvgl::lv_obj_get_style_width(screen, lvgl::lv_part_t_LV_PART_MAIN),
                        lvgl::lv_obj_get_style_height(screen, lvgl::lv_part_t_LV_PART_MAIN),
                        lvgl::lv_obj_get_style_layout(screen, lvgl::lv_part_t_LV_PART_MAIN),
                        lvgl::lv_obj_get_style_flex_flow(screen, lvgl::lv_part_t_LV_PART_MAIN),
                    ))
                })
                .unwrap()
        }

        #[task::test]
        async fn shell_startup_failure_cleans_up_login_and_layout() {
            static LOGIN_FAIL_DELETE: &str = "login_fail_delete";

            let standard = testing::initialize(false, false).await;
            let manager = headless_graphics_manager().await;
            let baseline_windows = manager
                .with_lvgl(|lvgl| manager.get_window_count(lvgl))
                .await
                .unwrap();
            let screen = manager
                .with_lvgl(|lvgl| manager.get_current_screen(lvgl))
                .await
                .unwrap();
            let baseline_screen = screen_counts(manager, screen);
            let baseline_style = screen_style(manager, screen);

            EVENT_LOG.lock().unwrap().clear();

            // `Login::new_with` reads the accounts, so the shell is built on
            // this task and not on a thread of `run_with_timeout`.
            let (finished, watchdog) = std::sync::mpsc::channel::<()>();
            std::thread::spawn(move || {
                if watchdog.recv_timeout(Duration::from_secs(5)).is_err() {
                    std::eprintln!("Shell::new_with hung (likely deadlocked on the graphics lock)");
                    std::process::exit(1)
                }
            });
            let error = {
                let layout = Layout::new(standard.context);
                let login = Login::new_with(standard.context, manager, |window, _guard| {
                    // SAFETY: the guard held by `Login::new_with` owns the
                    // graphics lock while this closure runs.
                    unsafe {
                        let child = lvgl::lv_obj_create(window.as_object());
                        assert!(!child.is_null());
                        attach_probe(
                            window.as_object(),
                            lvgl::lv_event_code_t_LV_EVENT_DELETE,
                            &LOGIN_FAIL_DELETE,
                        );
                    }
                    Err(Error::FailedToCreateObject)
                });
                Shell::new_with(standard, layout, login).await.err()
            };
            finished.send(()).unwrap();

            assert!(matches!(error, Some(Error::FailedToCreateObject)));
            assert_eq!(
                EVENT_LOG.lock().unwrap().as_slice(),
                &["login_fail_delete"],
                "failed Login setup must delete its partially constructed window once"
            );
            assert!(
                manager.try_lock().is_some(),
                "graphics lock must be released after Login setup error"
            );
            assert_eq!(
                manager
                    .with_lvgl(|lvgl| manager.get_window_count(lvgl))
                    .await
                    .unwrap(),
                baseline_windows
            );
            assert_eq!(screen_counts(manager, screen), baseline_screen);
            assert_eq!(screen_style(manager, screen), baseline_style);
        }

        #[task::test]
        async fn layout_setup_failure_cleans_up_partial_objects_and_restores_screen() {
            static HEADER_DELETE: &str = "layout_header_delete";
            static BODY_DELETE: &str = "layout_body_delete";

            let standard = testing::initialize(false, false).await;
            let context = standard.context;
            let manager = headless_graphics_manager().await;
            let baseline_windows = manager
                .with_lvgl(|lvgl| manager.get_window_count(lvgl))
                .await
                .unwrap();
            let screen = manager
                .with_lvgl(|lvgl| manager.get_current_screen(lvgl))
                .await
                .unwrap();
            let baseline_screen = screen_counts(manager, screen);
            let baseline_style = screen_style(manager, screen);

            for fail_at in [
                LayoutWidget::Header,
                LayoutWidget::Title,
                LayoutWidget::Network,
                LayoutWidget::Clock,
                LayoutWidget::Body,
            ] {
                EVENT_LOG.lock().unwrap().clear();

                let error =
                    run_with_timeout("Layout::new_with", Duration::from_secs(5), move || {
                        xila::task::block_on(Layout::new_with(
                            context,
                            manager,
                            |widget, parent| {
                                if widget == fail_at {
                                    return null_mut();
                                }
                                let object = unsafe { widget.create(parent) };
                                if !object.is_null() {
                                    unsafe {
                                        match widget {
                                            LayoutWidget::Header => attach_probe(
                                                object,
                                                lvgl::lv_event_code_t_LV_EVENT_DELETE,
                                                &HEADER_DELETE,
                                            ),
                                            LayoutWidget::Body => attach_probe(
                                                object,
                                                lvgl::lv_event_code_t_LV_EVENT_DELETE,
                                                &BODY_DELETE,
                                            ),
                                            _ => {}
                                        }
                                    }
                                }
                                object
                            },
                        ))
                        .err()
                    });

                assert!(
                    matches!(error, Some(Error::FailedToCreateObject)),
                    "failing at {fail_at:?} must return FailedToCreateObject"
                );
                let expected_deletes: &[&str] = match fail_at {
                    LayoutWidget::Header => &[],
                    LayoutWidget::Title
                    | LayoutWidget::Network
                    | LayoutWidget::Clock
                    | LayoutWidget::Body => &[HEADER_DELETE],
                };
                assert_eq!(
                    EVENT_LOG.lock().unwrap().as_slice(),
                    expected_deletes,
                    "failing at {fail_at:?} must delete all previously created layout widgets"
                );
                assert!(
                    manager.try_lock().is_some(),
                    "graphics lock must be released after failing at {fail_at:?}"
                );
                assert_eq!(
                    manager
                        .with_lvgl(|lvgl| manager.get_window_count(lvgl))
                        .await
                        .unwrap(),
                    baseline_windows
                );
                assert_eq!(
                    screen_counts(manager, screen),
                    baseline_screen,
                    "screen child and callback counts must return to baseline after failing at {fail_at:?}"
                );
                assert_eq!(
                    screen_style(manager, screen),
                    baseline_style,
                    "screen size and flex flow must return to baseline after failing at {fail_at:?}"
                );
            }

            // Also verify pre-existing local size and flex flow values are restored.
            manager
                .lock_function_sync(|| unsafe {
                    lvgl::lv_obj_set_size(screen, 200, 150);
                    lvgl::lv_obj_set_flex_flow(screen, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_ROW);
                    Ok(())
                })
                .unwrap();
            let custom_style = screen_style(manager, screen);
            assert_eq!(
                custom_style,
                (
                    200,
                    150,
                    lvgl::lv_layout_t_LV_LAYOUT_FLEX as u16,
                    lvgl::lv_flex_flow_t_LV_FLEX_FLOW_ROW,
                )
            );

            let error = run_with_timeout(
                "Layout::new_with custom style",
                Duration::from_secs(5),
                move || {
                    xila::task::block_on(Layout::new_with(context, manager, |widget, parent| {
                        if widget == LayoutWidget::Body {
                            return null_mut();
                        }
                        unsafe { widget.create(parent) }
                    }))
                    .err()
                },
            );
            assert!(matches!(error, Some(Error::FailedToCreateObject)));
            assert_eq!(screen_counts(manager, screen), baseline_screen);
            assert_eq!(screen_style(manager, screen), custom_style);

            // Clean up the test's custom local style overrides so later tests see
            // the original screen state.
            manager
                .lock_function_sync(|| unsafe {
                    for prop in [
                        lvgl::_lv_style_id_t_LV_STYLE_WIDTH as lvgl::lv_style_prop_t,
                        lvgl::_lv_style_id_t_LV_STYLE_HEIGHT as lvgl::lv_style_prop_t,
                        lvgl::_lv_style_id_t_LV_STYLE_FLEX_FLOW as lvgl::lv_style_prop_t,
                        lvgl::_lv_style_id_t_LV_STYLE_LAYOUT as lvgl::lv_style_prop_t,
                    ] {
                        lvgl::lv_obj_remove_local_style_prop(screen, prop, lvgl::LV_STATE_DEFAULT);
                    }
                    Ok(())
                })
                .unwrap();
            assert_eq!(screen_style(manager, screen), baseline_style);
        }

        #[task::test]
        async fn main_returns_exit_status_two_on_layout_object_creation_failure() {
            let standard = testing::initialize(false, false).await;
            let manager = headless_graphics_manager().await;
            let screen = manager
                .with_lvgl(|lvgl| manager.get_current_screen(lvgl))
                .await
                .unwrap();
            let baseline_screen = screen_counts(manager, screen);
            let baseline_style = screen_style(manager, screen);

            let status = run_with_timeout("main_with", Duration::from_secs(5), move || {
                xila::task::block_on(main_with(
                    standard,
                    alloc::vec![alloc::string::String::from("--show-keyboard")],
                    |standard| {
                        let context = standard.context;
                        let layout = Layout::new_with(context, manager, |widget, parent| {
                            if widget == LayoutWidget::Body {
                                return null_mut();
                            }
                            unsafe { widget.create(parent) }
                        });
                        let login = Login::new(context);
                        Shell::new_with(standard, layout, login)
                    },
                ))
                .err()
                .map(NonZeroUsize::get)
            });

            assert_eq!(
                status,
                Some(2),
                "Error::FailedToCreateObject must map to exit status 2"
            );
            assert!(manager.try_lock().is_some());
            assert_eq!(screen_counts(manager, screen), baseline_screen);
            assert_eq!(screen_style(manager, screen), baseline_style);
        }

        /// A context that has no account, like a device before its first login.
        async fn context_without_account(
            standard: &xila::executable::Standard<'static>,
            manager: &'static graphics::Manager,
        ) -> &'static xila::executable::ExecutableContext {
            let old_context = standard.context;
            let task = old_context.task_manager.get_current_task_identifier().await;
            old_context
                .task_manager
                .set_user(task, xila::users::UserIdentifier::ROOT)
                .unwrap();
            // Without its home too: a new account does not get the identifier of a home
            // owner, and the file system knows only the users of the first manager.
            for path in [
                "/system/accounts/users/administrator",
                "/users/administrator",
            ] {
                old_context
                    .virtual_file_system
                    .remove(task, path)
                    .await
                    .unwrap();
            }
            let users = Box::leak(Box::new(xila::users::Manager::new()));
            users
                .add_group(
                    xila::users::names::SUDO_GROUP_IDENTIFIER,
                    xila::users::names::SUDO_GROUP_NAME,
                    &[],
                )
                .unwrap();
            let mut context = xila::executable::ExecutableContext::new(
                old_context.task_manager,
                users,
                old_context.virtual_file_system,
                old_context.time_manager,
            );
            context.graphics_manager = Some(manager);
            Box::leak(Box::new(context))
        }

        /// Press the button of the first boot assistant until it closes. The
        /// test context has no Wi-Fi interface, so one press is enough.
        #[cfg(feature = "first-boot-assistant")]
        async fn skip_first_boot_assistant(login: &mut Login, manager: &'static graphics::Manager) {
            assert!(login.has_assistant());
            assert_eq!(login.get_logged_user(), None);
            manager
                .with_lvgl(|lvgl| {
                    // The login form is hidden, so the assistant is the only
                    // visible window. Its header is its first child.
                    let window = (0..manager.get_window_count(lvgl)?)
                        .map(|index| manager.get_window_identifier(lvgl, index).unwrap())
                        .map(|window| window as *mut lvgl::lv_obj_t)
                        .find(|&window| unsafe {
                            !lvgl::lv_obj_has_flag(window, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN)
                        })
                        .unwrap();
                    // SAFETY: the session holds the lock and the window is live.
                    unsafe {
                        let header = lvgl::lv_obj_get_child(window, 0);
                        let button = lvgl::lv_obj_get_child_by_type(
                            header,
                            0,
                            &raw const lvgl::lv_button_class,
                        );
                        assert!(!button.is_null());
                        lvgl::lv_obj_send_event(
                            button,
                            lvgl::lv_event_code_t_LV_EVENT_CLICKED,
                            null_mut(),
                        );
                    }
                    Ok(())
                })
                .await
                .unwrap();
            login.event_handler().await;
            assert!(!login.has_assistant());
        }

        #[task::test]
        async fn login_creates_the_first_graphical_account() {
            let standard = testing::initialize(false, false).await;
            let manager = headless_graphics_manager().await;
            let context = context_without_account(&standard, manager).await;
            let mut login = Login::new(context).await.unwrap();
            assert!(login.is_creating_first_account());
            let password = alloc::ffi::CString::new(testing::administrator_password()).unwrap();
            login.set_fields(c"alice", &password, &password).await;
            login.authenticate().await.unwrap();
            #[cfg(feature = "first-boot-assistant")]
            {
                // The session starts only when the assistant closes.
                let task = context.task_manager.get_current_task_identifier().await;
                assert_eq!(
                    context.task_manager.get_user(task).unwrap(),
                    xila::users::UserIdentifier::ROOT
                );
                skip_first_boot_assistant(&mut login, manager).await;
                assert_ne!(
                    context.task_manager.get_user(task).unwrap(),
                    xila::users::UserIdentifier::ROOT
                );
            }
            assert_eq!(
                login.get_logged_user(),
                Some(context.users_manager.get_user_identifier("alice").unwrap())
            );
        }

        #[task::test]
        async fn login_refuses_invalid_first_account_fields() {
            use xila::authentication::Error as AuthenticationError;

            let standard = testing::initialize(false, false).await;
            let manager = headless_graphics_manager().await;
            let context = context_without_account(&standard, manager).await;
            let task = context.task_manager.get_current_task_identifier().await;
            let mut login = Login::new(context).await.unwrap();
            let password = alloc::ffi::CString::new(testing::administrator_password()).unwrap();
            let other =
                alloc::ffi::CString::new(alloc::format!("{}0", testing::administrator_password()))
                    .unwrap();

            let empty = alloc::ffi::CString::default();

            login.set_fields(c"", &password, &password).await;
            assert!(matches!(
                login.authenticate().await,
                Err(Error::AuthenticationFailed(
                    AuthenticationError::InvalidUserName
                ))
            ));
            login.set_fields(c"alice", &empty, &empty).await;
            assert!(matches!(
                login.authenticate().await,
                Err(Error::AuthenticationFailed(
                    AuthenticationError::EmptyPassword
                ))
            ));
            login.set_fields(c"alice", &password, &other).await;
            assert!(matches!(
                login.authenticate().await,
                Err(Error::PasswordsDoNotMatch)
            ));
            login.set_fields(c"1alice", &password, &password).await;
            assert!(matches!(
                login.authenticate().await,
                Err(Error::AuthenticationFailed(
                    AuthenticationError::InvalidUserName
                ))
            ));

            // The form stays open, no account exists and no session started.
            assert!(login.is_creating_first_account());
            assert_eq!(login.get_logged_user(), None);
            assert!(context.users_manager.get_user_identifier("alice").is_err());
            assert!(context.users_manager.get_user_identifier("1alice").is_err());
            assert_eq!(
                context.task_manager.get_user(task).unwrap(),
                xila::users::UserIdentifier::ROOT
            );

            // A valid form then creates the account.
            login.set_fields(c"alice", &password, &password).await;
            login.authenticate().await.unwrap();
            #[cfg(feature = "first-boot-assistant")]
            skip_first_boot_assistant(&mut login, manager).await;
            assert!(login.get_logged_user().is_some());
        }

        /// After a reset of the accounts, the marker stays: the new first
        /// account logs in at once.
        #[cfg(feature = "first-boot-assistant")]
        #[task::test]
        async fn login_does_not_repeat_the_first_boot_assistant() {
            let standard = testing::initialize(false, false).await;
            let manager = headless_graphics_manager().await;
            let context = context_without_account(&standard, manager).await;
            let task = context.task_manager.get_current_task_identifier().await;
            xila::virtual_file_system::File::write_to_path(
                context.virtual_file_system,
                task,
                settings::FIRST_BOOT_MARKER_PATH,
                b"done",
            )
            .await
            .unwrap();
            let mut login = Login::new(context).await.unwrap();
            let password = alloc::ffi::CString::new(testing::administrator_password()).unwrap();
            login.set_fields(c"alice", &password, &password).await;
            login.authenticate().await.unwrap();
            assert!(!login.has_assistant());
            assert!(login.get_logged_user().is_some());
        }

        /// The assistant opens at each login of a `sudo` account until the
        /// user closes it once, so a power loss does not lose it. Another account does
        /// not open it.
        #[cfg(feature = "first-boot-assistant")]
        #[task::test]
        async fn login_opens_the_first_boot_assistant_until_it_closes() {
            let standard = testing::initialize(false, false).await;
            let manager = headless_graphics_manager().await;
            let context = standard.context;
            let task = context.task_manager.get_current_task_identifier().await;
            let become_root = || {
                context
                    .task_manager
                    .set_user(task, xila::users::UserIdentifier::ROOT)
                    .unwrap();
            };
            become_root();
            let password = alloc::ffi::CString::new(testing::administrator_password()).unwrap();
            let authentication_context = xila::authentication::Context {
                virtual_file_system: context.virtual_file_system,
                task_manager: context.task_manager,
                users_manager: context.users_manager,
                task,
            };
            xila::authentication::user::create_user(
                &authentication_context,
                "bob",
                testing::administrator_password(),
                None,
            )
            .await
            .unwrap();

            let mut login = Login::new(context).await.unwrap();
            login.set_fields(c"bob", &password, c"").await;
            login.authenticate().await.unwrap();
            assert!(!login.has_assistant());
            assert!(login.get_logged_user().is_some());
            drop(login);

            // The first login stops while the assistant is open, as at a power
            // loss. The second one closes it.
            for close in [false, true] {
                become_root();
                let mut login = Login::new(context).await.unwrap();
                login.set_fields(c"administrator", &password, c"").await;
                login.authenticate().await.unwrap();
                assert!(login.has_assistant());
                assert_eq!(login.get_logged_user(), None);
                if close {
                    skip_first_boot_assistant(&mut login, manager).await;
                    assert!(login.get_logged_user().is_some());
                }
            }

            become_root();
            let mut login = Login::new(context).await.unwrap();
            login.set_fields(c"administrator", &password, c"").await;
            login.authenticate().await.unwrap();
            assert!(!login.has_assistant());
            assert!(login.get_logged_user().is_some());
        }

        /// A marker that cannot be written does not stop the login. The
        /// assistant then opens again.
        #[cfg(feature = "first-boot-assistant")]
        #[task::test]
        async fn login_continues_when_the_first_boot_marker_cannot_be_written() {
            let standard = testing::initialize(false, false).await;
            let manager = headless_graphics_manager().await;
            let context = standard.context;
            let task = context.task_manager.get_current_task_identifier().await;
            let become_root = || {
                context
                    .task_manager
                    .set_user(task, xila::users::UserIdentifier::ROOT)
                    .unwrap();
            };
            become_root();
            // Without its directory, the marker cannot be written.
            context
                .virtual_file_system
                .remove(task, "/configuration/applications")
                .await
                .unwrap();
            let password = alloc::ffi::CString::new(testing::administrator_password()).unwrap();

            for _ in 0..2 {
                become_root();
                let mut login = Login::new(context).await.unwrap();
                login.set_fields(c"administrator", &password, c"").await;
                login.authenticate().await.unwrap();
                skip_first_boot_assistant(&mut login, manager).await;
                assert!(login.get_logged_user().is_some());
            }
        }

        #[task::test]
        async fn login_goes_back_to_the_normal_login_when_another_login_creates_the_first_account()
        {
            use xila::authentication::Error as AuthenticationError;

            let standard = testing::initialize(false, false).await;
            let manager = headless_graphics_manager().await;
            let context = context_without_account(&standard, manager).await;
            let task = context.task_manager.get_current_task_identifier().await;
            let mut login = Login::new(context).await.unwrap();
            assert!(login.is_creating_first_account());

            // Another login creates the first account after the form opened.
            let authentication_context = xila::authentication::Context {
                virtual_file_system: context.virtual_file_system,
                task_manager: context.task_manager,
                users_manager: context.users_manager,
                task,
            };
            let other_password = alloc::format!("{}0", testing::administrator_password());
            let other = xila::authentication::user::create_first_user(
                &authentication_context,
                "bob",
                &other_password,
            )
            .await
            .unwrap();
            let password = alloc::ffi::CString::new(testing::administrator_password()).unwrap();
            login.set_fields(c"alice", &password, &password).await;
            assert!(matches!(
                login.authenticate().await,
                Err(Error::AuthenticationFailed(
                    AuthenticationError::AccountAlreadyExists
                ))
            ));
            // The form is the normal login, and no session started.
            assert!(!login.is_creating_first_account());
            assert!(!has_account_heading(manager));
            assert_eq!(login.get_logged_user(), None);
            assert!(context.users_manager.get_user_identifier("alice").is_err());
            assert_eq!(
                context.task_manager.get_user(task).unwrap(),
                xila::users::UserIdentifier::ROOT
            );

            // The normal login of the other account works.
            let other_password = alloc::ffi::CString::new(other_password).unwrap();
            let empty = alloc::ffi::CString::default();
            login.set_fields(c"bob", &other_password, &empty).await;
            login.authenticate().await.unwrap();
            #[cfg(feature = "first-boot-assistant")]
            skip_first_boot_assistant(&mut login, manager).await;
            assert_eq!(login.get_logged_user(), Some(other));
        }

        /// Whether the login card shows the heading of the first account.
        fn has_account_heading(manager: &'static graphics::Manager) -> bool {
            manager
                .lock_function_sync(|| unsafe {
                    let window = lvgl::lv_obj_get_child(lvgl::lv_screen_active(), -1);
                    let card = lvgl::lv_obj_get_child(window, 0);
                    let heading = xila::internationalization::t!(c"login.title");
                    Ok((0..lvgl::lv_obj_get_child_count(card) as i32).any(|index| {
                        let child = lvgl::lv_obj_get_child(card, index);
                        lvgl::lv_obj_check_type(child, &raw const lvgl::lv_label_class)
                            && core::ffi::CStr::from_ptr(lvgl::lv_label_get_text(child)) == heading
                    }))
                })
                .unwrap()
        }

        #[task::test]
        async fn account_heading_fits_a_narrow_card() {
            let standard = testing::initialize(false, false).await;
            let manager = headless_graphics_manager().await;
            let context = context_without_account(&standard, manager).await;
            let login = Login::new(context).await.unwrap();
            assert!(has_account_heading(manager));

            manager
                .lock_function_sync(|| unsafe {
                    let window = lvgl::lv_obj_get_child(lvgl::lv_screen_active(), -1);
                    lvgl::lv_obj_set_width(window, 128);
                    lvgl::lv_obj_update_layout(window);
                    let card = lvgl::lv_obj_get_child(window, 0);
                    let heading = lvgl::lv_obj_get_child(card, 0);
                    assert!(lvgl::lv_obj_get_x(heading) >= 0);
                    assert!(
                        lvgl::lv_obj_get_width(heading) <= lvgl::lv_obj_get_content_width(card)
                    );
                    let button =
                        lvgl::lv_obj_get_child_by_type(card, 0, &raw const lvgl::lv_button_class);
                    let label = lvgl::lv_obj_get_child(button, 0);
                    assert!(
                        lvgl::lv_obj_get_width(label) <= lvgl::lv_obj_get_content_width(button)
                    );
                    Ok(())
                })
                .unwrap();

            drop(login);
        }

        #[task::test]
        async fn login_sets_a_first_password_before_the_session_starts() {
            let standard = testing::initialize(false, false).await;
            #[cfg_attr(not(feature = "first-boot-assistant"), allow(unused_variables))]
            let manager = headless_graphics_manager().await;
            let context = standard.context;
            let task = context.task_manager.get_current_task_identifier().await;
            let users_manager = context.users_manager;
            let administrator = users_manager.get_user_identifier("administrator").unwrap();
            let group = users_manager.get_user_primary_group(administrator).unwrap();
            // The record that the seed writes: an empty hash and salt.
            let record = alloc::format!(
                r#"{{"version":1,"identifier":{},"name":"administrator","primary_group":{},"home":"/users/administrator","hash":"","salt":""}}"#,
                administrator.as_u16(),
                group.as_u16()
            );
            xila::virtual_file_system::File::write_to_path(
                context.virtual_file_system,
                task,
                "/system/accounts/users/administrator",
                record.as_bytes(),
            )
            .await
            .unwrap();
            let initial_user = context.task_manager.get_user(task).unwrap();

            // Generated passwords: the new one, and a different confirmation.
            let chosen = alloc::ffi::CString::new(testing::administrator_password()).unwrap();
            let other =
                alloc::ffi::CString::new(alloc::format!("{}0", testing::administrator_password()))
                    .unwrap();
            let empty = alloc::ffi::CString::default();

            let mut login = Login::new(context).await.unwrap();

            login.set_fields(c"administrator", &empty, &empty).await;
            login.authenticate().await.unwrap();
            assert!(login.is_setting_first_password());
            assert_eq!(login.get_logged_user(), None);

            login.set_fields(c"administrator", &chosen, &other).await;
            assert!(matches!(
                login.authenticate().await,
                Err(Error::PasswordsDoNotMatch)
            ));
            login.set_fields(c"administrator", &empty, &empty).await;
            assert!(matches!(
                login.authenticate().await,
                Err(Error::AuthenticationFailed(
                    xila::authentication::Error::EmptyPassword
                ))
            ));
            assert_eq!(login.get_logged_user(), None);
            assert_eq!(context.task_manager.get_user(task).unwrap(), initial_user);

            login.set_fields(c"administrator", &chosen, &chosen).await;
            login.authenticate().await.unwrap();
            #[cfg(feature = "first-boot-assistant")]
            skip_first_boot_assistant(&mut login, manager).await;
            assert_eq!(login.get_logged_user(), Some(administrator));
            assert_eq!(context.task_manager.get_user(task).unwrap(), administrator);
            drop(login);
            // Account records are readable by root only.
            context
                .task_manager
                .set_user(task, xila::users::UserIdentifier::ROOT)
                .unwrap();

            let authentication_context = xila::authentication::Context {
                virtual_file_system: context.virtual_file_system,
                task_manager: context.task_manager,
                users_manager,
                task,
            };
            assert!(
                xila::authentication::user::authenticate_user(
                    &authentication_context,
                    "administrator",
                    chosen.to_str().unwrap()
                )
                .await
                .is_ok()
            );
        }

        #[task::test]
        async fn login_leaves_the_first_password_when_another_login_set_one() {
            let standard = testing::initialize(false, false).await;
            headless_graphics_manager().await;
            let context = standard.context;
            let task = context.task_manager.get_current_task_identifier().await;
            let users_manager = context.users_manager;
            let administrator = users_manager.get_user_identifier("administrator").unwrap();
            let group = users_manager.get_user_primary_group(administrator).unwrap();
            let record = alloc::format!(
                r#"{{"version":1,"identifier":{},"name":"administrator","primary_group":{},"home":"/users/administrator","hash":"","salt":""}}"#,
                administrator.as_u16(),
                group.as_u16()
            );
            xila::virtual_file_system::File::write_to_path(
                context.virtual_file_system,
                task,
                "/system/accounts/users/administrator",
                record.as_bytes(),
            )
            .await
            .unwrap();
            let authentication_context = xila::authentication::Context {
                virtual_file_system: context.virtual_file_system,
                task_manager: context.task_manager,
                users_manager,
                task,
            };
            let other = alloc::format!("{}0", testing::administrator_password());
            let chosen = alloc::ffi::CString::new(testing::administrator_password()).unwrap();

            let mut login = Login::new(context).await.unwrap();
            login.set_fields(c"administrator", c"", c"").await;
            login.authenticate().await.unwrap();
            assert!(login.is_setting_first_password());

            // Another console sets the first password in the meantime.
            xila::authentication::user::set_first_password(
                &authentication_context,
                "administrator",
                &other,
            )
            .await
            .unwrap();

            login.set_fields(c"administrator", &chosen, &chosen).await;
            assert!(matches!(
                login.authenticate().await,
                Err(Error::AuthenticationFailed(
                    xila::authentication::Error::PasswordAlreadySet
                ))
            ));
            assert!(!login.is_setting_first_password());
            assert_eq!(login.get_logged_user(), None);
            drop(login);
            assert!(
                xila::authentication::user::authenticate_user(
                    &authentication_context,
                    "administrator",
                    &other
                )
                .await
                .is_ok()
            );
        }

        /// A device that never answers, to suspend the task that reads it.
        struct StalledDevice;
        impl MountOperations for StalledDevice {
            fn unmount(&self) -> xila::io_error::Result<()> {
                Ok(())
            }
        }
        impl DirectCharacterDevice for StalledDevice {}
        impl DirectBaseOperations for StalledDevice {
            fn read(
                &self,
                _: &mut Context<'_>,
                _: &mut [u8],
                _: Size,
            ) -> Poll<xila::io_error::Result<usize>> {
                Poll::Pending
            }

            fn write(
                &self,
                _: &mut Context<'_>,
                _: &[u8],
                _: Size,
            ) -> Poll<xila::io_error::Result<usize>> {
                Poll::Pending
            }
        }

        #[task::test]
        async fn a_failed_login_has_one_message() {
            shell_authentication::reset_for_tests();
            let standard = testing::initialize(false, false).await;
            let _manager = headless_graphics_manager().await;
            let mut login = Login::new(standard.context).await.unwrap();
            let wrong =
                alloc::ffi::CString::new(alloc::format!("{}0", testing::administrator_password()))
                    .unwrap();
            let mut messages = Vec::new();
            for name in [c"absent", c"administrator"] {
                login.set_fields(name, &wrong, c"").await;
                let error = login.authenticate().await.unwrap_err();
                messages.push(alloc::format!("{error}"));
            }
            assert_eq!(messages[0], messages[1]);
            shell_authentication::reset_for_tests();
        }

        #[task::test]
        async fn login_shows_that_the_user_must_wait_after_failed_passwords() {
            shell_authentication::reset_for_tests();
            let standard = testing::initialize(false, false).await;
            let manager = headless_graphics_manager().await;
            let mut login = Login::new(standard.context).await.unwrap();
            login.set_fields(c"administrator", c"wrong", c"").await;
            for _ in 0..3 {
                assert!(matches!(
                    login.authenticate().await,
                    Err(Error::AuthenticationFailed(
                        xila::authentication::Error::InvalidPassword
                    ))
                ));
            }

            assert!(matches!(
                login.authenticate().await,
                Err(Error::AuthenticationWait)
            ));
            assert_eq!(login.get_logged_user(), None);
            assert!(manager.try_lock().is_some());
            shell_authentication::reset_for_tests();
        }

        #[cfg(feature = "session-lock")]
        mod session_lock {
            use super::*;
            use crate::{lock::locked_user, views::visible};
            use alloc::ffi::CString;

            /// Open a desktop with one window, then lock its session.
            async fn locked_shell() -> (Shell, graphics::OwnedWindow) {
                shell_authentication::reset_for_tests();
                let standard = testing::initialize(false, false).await;
                let manager = headless_graphics_manager().await;
                let user = standard
                    .context
                    .users_manager
                    .get_user_identifier("administrator")
                    .unwrap();
                let mut shell = Shell::new(standard).await.unwrap();
                shell.start_desktop().await.unwrap();
                let window = manager
                    .with_lvgl(|lvgl| manager.create_window(lvgl))
                    .await
                    .unwrap();
                run_desk(&mut shell).await;
                assert!(is_shown(window.as_object()));
                shell.cover_session(user).await;
                assert!(!is_shown(window.as_object()));
                (shell, window)
            }

            async fn run_desk(shell: &mut Shell) {
                let (desk, home) = (shell.desk.as_mut(), shell.home.as_mut());
                desk.unwrap().run(home.unwrap()).await;
            }

            /// Whether the object and each of its parents are visible.
            fn is_shown(mut object: *mut lvgl::lv_obj_t) -> bool {
                graphics::ffi_manager()
                    .lock_function_sync(|| {
                        // SAFETY: the object is live under the lock.
                        unsafe {
                            while !object.is_null() && visible(object) {
                                object = lvgl::lv_obj_get_parent(object);
                            }
                            Ok(object.is_null())
                        }
                    })
                    .unwrap()
            }

            fn wrong_password() -> CString {
                CString::new("a".repeat(8)).unwrap()
            }

            async fn submit(shell: &mut Shell, password: &core::ffi::CStr) -> Option<Error> {
                let context = shell.context;
                let lock = shell.lock.as_mut().unwrap();
                assert!(!lock.run(context).await);
                let form = lock.form().unwrap();
                form.set_fields(c"administrator", password, c"").await;
                form.authenticate().await.err()
            }

            /// Open the session, so that the next test starts without a lock.
            async fn unlock(shell: &mut Shell) {
                let password = CString::new(testing::administrator_password()).unwrap();
                assert!(submit(shell, &password).await.is_none());
                let task = shell
                    .context
                    .task_manager
                    .get_current_task_identifier()
                    .await;
                shell.update_lock(task).await.unwrap();
                assert!(shell.lock.is_none());
                assert_eq!(locked_user(), None);
            }

            #[task::test]
            async fn a_new_shell_keeps_the_session_locked() {
                let (shell, window) = locked_shell().await;
                let user = locked_user();
                assert!(user.is_some());
                drop(shell);
                assert_eq!(locked_user(), user);
                assert!(!is_shown(window.as_object()));

                let standard = testing::initialize(false, false).await;
                let mut shell = Shell::new(standard).await.unwrap();
                assert!(shell.login.is_none() && shell.desk.is_none());
                assert!(matches!(
                    submit(&mut shell, &wrong_password()).await,
                    Some(Error::AuthenticationFailed(
                        xila::authentication::Error::InvalidPassword
                    ))
                ));
                assert!(!is_shown(window.as_object()));

                // The desk is in front after a new start. It shows the window later.
                unlock(&mut shell).await;
                assert!(shell.desk.is_some() && shell.home.is_some());
                assert!(is_shown(shell.layout.get_windows_parent()));
            }

            #[task::test]
            async fn the_lock_has_the_retry_limit_of_the_login() {
                let (mut shell, _window) = locked_shell().await;
                for _ in 0..3 {
                    assert!(matches!(
                        submit(&mut shell, &wrong_password()).await,
                        Some(Error::AuthenticationFailed(_))
                    ));
                }
                // The right password must wait too.
                let password = CString::new(testing::administrator_password()).unwrap();
                assert!(matches!(
                    submit(&mut shell, &password).await,
                    Some(Error::AuthenticationWait)
                ));
                shell_authentication::reset_for_tests();
                unlock(&mut shell).await;
            }

            /// No login could open the session again, so one touch opens it.
            #[task::test]
            async fn one_touch_opens_the_session_of_an_account_without_a_password() {
                let (mut shell, _window) = locked_shell().await;
                let context = shell.context;
                let task = context.task_manager.get_current_task_identifier().await;
                let user = locked_user().unwrap();
                let group = context.users_manager.get_user_primary_group(user).unwrap();
                // The record that the seed writes: an empty hash and salt.
                let record = alloc::format!(
                    r#"{{"version":1,"identifier":{},"name":"administrator","primary_group":{},"home":"/users/administrator","hash":"","salt":""}}"#,
                    user.as_u16(),
                    group.as_u16()
                );
                xila::virtual_file_system::File::write_to_path(
                    context.virtual_file_system,
                    task,
                    "/system/accounts/users/administrator",
                    record.as_bytes(),
                )
                .await
                .unwrap();

                shell.update_lock(task).await.unwrap();
                let form = shell.lock.as_mut().unwrap().form().unwrap();
                form.click_submit().await;
                shell.update_lock(task).await.unwrap();
                assert!(shell.lock.is_none());
                assert_eq!(locked_user(), None);
            }
        }

        #[cfg(feature = "notifications")]
        mod notifications {
            use super::*;
            use crate::notification_queue::PATH;
            use std::{ffi::CStr, string::String};
            use xila::{
                executable::ExecutableContext, file_system::AccessFlags, users::UserIdentifier,
                virtual_file_system::File,
            };

            /// Post `message` as the program `name` of `user`, then become root again.
            async fn post(
                context: &'static ExecutableContext,
                user: UserIdentifier,
                name: &str,
                message: &str,
            ) {
                let manager = context.task_manager;
                let task = manager.get_current_task_identifier().await;
                manager.set_user(task, user).unwrap();
                manager.set_name(task, name.into()).unwrap();
                let mut file = File::open(
                    context.virtual_file_system,
                    task,
                    PATH,
                    AccessFlags::Write.into(),
                )
                .await
                .unwrap();
                file.write(message.as_bytes()).await.unwrap();
                manager.set_user(task, UserIdentifier::ROOT).unwrap();
            }

            /// Run one pass as `user` and return the texts of the visible banner.
            async fn run(shell: &mut Shell, user: UserIdentifier) -> Vec<String> {
                let manager = shell.context.task_manager;
                let task = manager.get_current_task_identifier().await;
                manager.set_user(task, user).unwrap();
                shell.update_notifications(task);
                manager.set_user(task, UserIdentifier::ROOT).unwrap();

                let banner = shell.notifications.as_ref().unwrap().banner();
                let _guard = graphics::ffi_manager().lock().await;
                if banner.is_null() {
                    return Vec::new();
                }
                // SAFETY: the guard protects the live banner and its labels.
                unsafe {
                    lvgl::lv_obj_update_layout(banner);
                    (0..lvgl::lv_obj_get_child_count(banner) as i32)
                        .map(|index| {
                            let label = lvgl::lv_obj_get_child(banner, index);
                            let text = CStr::from_ptr(lvgl::lv_label_get_text(label));
                            text.to_str().unwrap().into()
                        })
                        .collect()
                }
            }

            async fn tap(shell: &Shell) {
                let banner = shell.notifications.as_ref().unwrap().banner();
                let _guard = graphics::ffi_manager().lock().await;
                // SAFETY: the guard protects the live banner.
                unsafe {
                    lvgl::lv_obj_send_event(
                        banner,
                        lvgl::lv_event_code_t_LV_EVENT_CLICKED,
                        null_mut(),
                    );
                }
            }

            async fn overlays() -> u32 {
                let _guard = graphics::ffi_manager().lock().await;
                // SAFETY: the guard protects the layer.
                unsafe { lvgl::lv_obj_get_child_count(lvgl::lv_layer_top()) }
            }

            #[task::test]
            async fn an_open_session_shows_one_message_at_a_time() {
                let standard = testing::initialize(false, false).await;
                let context = standard.context;
                headless_graphics_manager().await;
                let task = context.task_manager.get_current_task_identifier().await;
                crate::mount_notifications(context.virtual_file_system, task)
                    .await
                    .unwrap();
                let users = context.users_manager;
                let user = users.get_user_identifier("administrator").unwrap();
                let group = users.get_user_primary_group(user).unwrap();
                let other = UserIdentifier::new(1999);
                users.add_user(other, "other", group, "/").unwrap();

                let baseline = overlays().await;
                let mut shell = Shell::new(standard).await.unwrap();
                post(
                    context,
                    user,
                    "package/dev.example.clock",
                    "1Alarm\nWake up",
                )
                .await;
                post(context, other, "clock", "3Private").await;
                post(context, user, "dev.example.clock", "3False alarm").await;

                // Before the login, the messages wait.
                assert!(run(&mut shell, UserIdentifier::ROOT).await.is_empty());
                assert_eq!(overlays().await, baseline);
                shell.start_desktop().await.unwrap();

                let texts = run(&mut shell, user).await;
                assert!(texts[0].ends_with(" dev.example.clock"));
                assert!(!texts[0].contains("Not verified"));
                assert_eq!(texts[1..], ["Alarm", "Wake up"]);
                // The next message waits until the banner closes.
                assert_eq!(run(&mut shell, user).await, texts);

                tap(&shell).await;
                // The shell discards the message of another user.
                assert!(run(&mut shell, user).await.is_empty());
                let texts = run(&mut shell, user).await;
                assert!(texts[0].ends_with(" Not verified: dev.example.clock"));
                assert_eq!(texts[1..], ["False alarm"]);

                // Without a session, the banner closes and the next message waits.
                post(context, user, "clock", "2Later").await;
                shell.home = None;
                shell.desk = None;
                assert!(run(&mut shell, user).await.is_empty());
                assert_eq!(overlays().await, baseline);
                assert!(run(&mut shell, user).await.is_empty());
                shell.start_desktop().await.unwrap();
                assert_eq!(run(&mut shell, user).await[1..], ["Later"]);

                // The end of the shell deletes the banner and the home indicator.
                drop(shell);
                assert_eq!(overlays().await, baseline);
            }

            #[cfg(feature = "session-lock")]
            #[task::test]
            async fn a_locked_session_shows_no_notification() {
                shell_authentication::reset_for_tests();
                let standard = testing::initialize(false, false).await;
                let next_standard = standard.duplicate().await.unwrap();
                let context = standard.context;
                headless_graphics_manager().await;
                let task_manager = context.task_manager;
                let task = task_manager.get_current_task_identifier().await;
                crate::mount_notifications(context.virtual_file_system, task)
                    .await
                    .unwrap();
                let user = context
                    .users_manager
                    .get_user_identifier("administrator")
                    .unwrap();
                let mut shell = Shell::new(standard).await.unwrap();
                shell.start_desktop().await.unwrap();
                post(context, user, "clock", "1Visible").await;
                assert_eq!(run(&mut shell, user).await.len(), 2);

                // The lock closes the banner before the next pass of the shell.
                shell.cover_session(user).await;
                assert!(shell.notifications.as_ref().unwrap().banner().is_null());
                post(context, user, "clock", "1Waiting").await;
                assert!(run(&mut shell, user).await.is_empty());
                shell.unlock_session(task).await.unwrap();
                assert_eq!(run(&mut shell, user).await[1..], ["Waiting"]);

                // A new shell for the locked session has the notifications too.
                shell.cover_session(user).await;
                post(context, user, "clock", "1Next").await;
                drop(shell);
                let mut shell = Shell::new(next_standard).await.unwrap();
                assert!(shell.lock.is_some());
                assert!(run(&mut shell, user).await.is_empty());
                task_manager.set_user(task, user).unwrap();
                shell.unlock_session(task).await.unwrap();
                assert_eq!(run(&mut shell, user).await[1..], ["Next"]);
            }

            #[task::test]
            async fn a_long_message_has_more_lines() {
                let standard = testing::initialize(false, false).await;
                let context = standard.context;
                headless_graphics_manager().await;
                let task = context.task_manager.get_current_task_identifier().await;
                crate::mount_notifications(context.virtual_file_system, task)
                    .await
                    .unwrap();
                let mut shell = Shell::new(standard).await.unwrap();
                shell.start_desktop().await.unwrap();
                let message = std::format!("2{}\n{}", "Title ".repeat(8), "Wide ".repeat(25));
                post(context, UserIdentifier::ROOT, "clock", &message).await;
                assert_eq!(run(&mut shell, UserIdentifier::ROOT).await.len(), 3);

                let banner = shell.notifications.as_ref().unwrap().banner();
                let _guard = graphics::ffi_manager().lock().await;
                // SAFETY: the guard protects the live banner and its labels.
                unsafe {
                    for (index, lines) in [(0, 1), (1, 2), (2, 3)] {
                        let label = lvgl::lv_obj_get_child(banner, index);
                        let part = lvgl::lv_part_t_LV_PART_MAIN;
                        let font = lvgl::lv_obj_get_style_text_font(label, part);
                        let space = lvgl::lv_obj_get_style_text_line_space(label, part);
                        assert_eq!(
                            lvgl::lv_obj_get_height(label),
                            lines * lvgl::lv_font_get_line_height(font) + (lines - 1) * space,
                            "label {index}"
                        );
                    }
                }
            }

            /// Milliseconds until LVGL deletes the visible banner.
            async fn time_left(shell: &Shell) -> i32 {
                let banner = shell.notifications.as_ref().unwrap().banner();
                let _guard = graphics::ffi_manager().lock().await;
                // SAFETY: the guard protects the live banner. Its delayed deletion
                // is an animation that did not start.
                unsafe { -(*lvgl::lv_anim_get(banner.cast(), None)).act_time }
            }

            #[task::test]
            async fn only_a_verified_error_keeps_its_banner_longer() {
                let standard = testing::initialize(false, false).await;
                let context = standard.context;
                headless_graphics_manager().await;
                let task = context.task_manager.get_current_task_identifier().await;
                crate::mount_notifications(context.virtual_file_system, task)
                    .await
                    .unwrap();
                let user = context
                    .users_manager
                    .get_user_identifier("administrator")
                    .unwrap();
                let mut shell = Shell::new(standard).await.unwrap();
                shell.start_desktop().await.unwrap();
                for (sender, name, message, is_longer) in [
                    (user, "clock", "1Error", false),
                    (user, "package/dev.example.clock", "1Error", true),
                    (user, "package/dev.example.clock", "2Warning", false),
                    (UserIdentifier::ROOT, "init", "1Error", true),
                ] {
                    post(context, sender, name, message).await;
                    assert!(!run(&mut shell, user).await.is_empty());
                    let time = time_left(&shell).await;
                    assert_eq!(time > 5_000, is_longer, "{name} {message}: {time} ms");
                    tap(&shell).await;
                }
            }

            #[task::test]
            async fn the_loop_of_the_shell_shows_a_message() {
                let standard = testing::initialize(false, false).await;
                let context = standard.context;
                headless_graphics_manager().await;
                let task = context.task_manager.get_current_task_identifier().await;
                crate::mount_notifications(context.virtual_file_system, task)
                    .await
                    .unwrap();
                let mut shell = Shell::new(standard).await.unwrap();
                shell.start_desktop().await.unwrap();
                post(context, UserIdentifier::ROOT, "clock", "3Ready").await;
                {
                    let mut running = core::pin::pin!(shell.main());
                    let mut end = core::pin::pin!(task::sleep(Duration::from_secs(1)));
                    core::future::poll_fn(|waker| {
                        // The loop ends only when the supervisor asks.
                        assert!(running.as_mut().poll(waker).is_pending());
                        end.as_mut().poll(waker)
                    })
                    .await;
                }
                assert!(!shell.notifications.as_ref().unwrap().banner().is_null());
            }

            #[task::test]
            async fn a_shell_without_the_queue_starts() {
                let standard = testing::initialize(false, false).await;
                headless_graphics_manager().await;
                let shell = Shell::new(standard).await.unwrap();
                assert!(shell.notifications.is_none());
            }
        }

        /// Destructors take the graphics lock with `block_on`. On the same
        /// executor, that wait never ends if a suspended task holds the lock.
        #[task::test]
        async fn login_releases_the_graphics_lock_while_the_check_is_suspended() {
            let standard = testing::initialize(false, false).await;
            let manager = headless_graphics_manager().await;
            let context = standard.context;
            let task = context.task_manager.get_current_task_identifier().await;
            context
                .task_manager
                .set_user(task, xila::users::UserIdentifier::ROOT)
                .unwrap();
            let mut login = Login::new(context).await.unwrap();
            login.set_fields(c"administrator", c"password", c"").await;
            login.click_submit().await;
            let record = "/system/accounts/users/administrator";
            let backup = "/system/accounts/administrator-test-backup";
            let file_system = context.virtual_file_system;
            file_system.rename(task, &record, &backup).await.unwrap();
            file_system
                .mount_character_device(task, record, StalledDevice)
                .await
                .unwrap();

            {
                let mut events = core::pin::pin!(login.event_handler());
                for _ in 0..32 {
                    let poll = core::future::poll_fn(|context| {
                        Poll::Ready(core::future::Future::poll(events.as_mut(), context))
                    })
                    .await;
                    assert!(poll.is_pending(), "the check must wait for the device");
                    assert!(
                        manager.try_lock().is_some(),
                        "a suspended check must not hold the graphics lock"
                    );
                }
            }
            file_system.unmount(record, false).await.unwrap();
            file_system.rename(task, &backup, &record).await.unwrap();
        }
    }
}
