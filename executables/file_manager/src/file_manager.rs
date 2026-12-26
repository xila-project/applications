use crate::error::{Error, Result};
use core::ptr::NonNull;
use xila::graphics::color::palette::{self, Hue};
use xila::graphics::{self, EventKind, FileBrowser, FileBrowserMode, OwnedWindow};
use xila::task;

/// The native file manager hosts the shared graphics file browser.
pub struct FileManager {
    context: &'static xila::executable::ExecutableContext,
    pub(super) graphics_manager: &'static graphics::Manager,
    pub(super) window: OwnedWindow,
    pub(super) browser: NonNull<FileBrowser>,
    pub(super) running: bool,
    #[cfg(feature = "file-actions")]
    pub(super) task: task::TaskIdentifier,
}

impl FileManager {
    /// Open the file manager at `directory`, an absolute path. When the browser cannot be
    /// created, for example for a relative path, the window is deleted again.
    pub async fn new(
        context: &'static xila::executable::ExecutableContext,
        directory: &str,
    ) -> Result<Self> {
        let graphics_manager = context
            .graphics_manager
            .ok_or(Error::FailedToCreateObject)?;
        let task = context.task_manager.get_current_task_identifier().await;
        let home = match context.task_manager.get_user(task) {
            Ok(user) => context.virtual_file_system.get_user_home(user).await.ok(),
            Err(_) => None,
        };
        let mut guard = graphics_manager.lock().await;
        let mut window = guard.with_lvgl(|lvgl| graphics_manager.create_window(lvgl))??;
        guard.with_lvgl(|lvgl| {
            window.set_application_name(lvgl, "File Manager");
            window.set_icon(lvgl, "Fm", WINDOW_ICON_COLOR)
        })?;
        let browser = match guard.with_lvgl(|lvgl| unsafe {
            FileBrowser::new(
                lvgl,
                window.as_object_mutable(),
                context.virtual_file_system,
                task,
                FileBrowserMode::Browse,
                directory,
                home.as_ref().map(|path| path.as_str()),
            )
        }) {
            Ok(Ok(browser)) => browser,
            Ok(Err(error)) => {
                let _ = guard.with_lvgl(|lvgl| window.delete(lvgl));
                return Err(error.into());
            }
            Err(error) => {
                let _ = guard.with_lvgl(|lvgl| window.delete(lvgl));
                return Err(error.into());
            }
        };
        #[cfg(any(feature = "file-actions", feature = "open-file"))]
        guard.with_lvgl(|lvgl| {
            // SAFETY: the browser is live under its owning window.
            unsafe { browser.as_ref() }.enable_actions(lvgl)
        })?;
        Ok(Self {
            context,
            graphics_manager,
            window,
            browser,
            running: true,
            #[cfg(feature = "file-actions")]
            task,
        })
    }

    /// Handle the queued events, then wait for the next one.
    pub async fn handle_events(&mut self) -> bool {
        {
            let mut guard = self.graphics_manager.lock().await;
            while let Ok(Some(event)) = guard.with_lvgl(|lvgl| self.window.pop_event(lvgl)) {
                if event.code == EventKind::Delete || event.code == EventKind::CloseRequested {
                    self.running = false;
                }
            }
        }
        #[cfg(any(feature = "file-actions", feature = "open-file"))]
        self.handle_action().await;
        // An action can take the close request from the queue. No event then follows it.
        if self.running {
            self.wait_for_window_event().await;
        }
        self.running
    }

    /// Not an `async fn`: a nested future costs flash in the build without actions.
    pub(super) fn wait_for_window_event(&self) -> impl Future<Output = ()> + '_ {
        task::suspend(move |ctx| {
            self.window.register_waker(ctx.waker());
            // The window keeps the last waker, so only an event before the
            // first registration wakes nothing: check the queue after the
            // registration. The check is skipped when another task holds the
            // lock. Such an event then waits for the next wake.
            if let Some(mut guard) = self.graphics_manager.try_lock()
                && guard
                    .with_lvgl(|lvgl| self.window.peek_event(lvgl))
                    .is_ok_and(|event| event.is_some())
            {
                ctx.waker().wake_by_ref();
            }
        })
    }

    pub fn browser(&self) -> NonNull<FileBrowser> {
        self.browser
    }

    pub fn context(&self) -> &'static xila::executable::ExecutableContext {
        self.context
    }
}

const WINDOW_ICON_COLOR: graphics::color::Color = palette::get(Hue::Cyan, palette::Tone::MAIN);

#[cfg(test)]
#[test]
fn window_icon_matches_platform_shortcut() {
    assert_eq!(WINDOW_ICON_COLOR, graphics::color::Color::new(0, 188, 212));
}
