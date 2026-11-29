use crate::error::{Error, Result};
use core::ptr::NonNull;
use xila::graphics::{self, EventKind, FileBrowser, FileBrowserMode, OwnedWindow};
use xila::task;

/// The native file manager hosts the shared graphics file browser.
pub struct FileManager {
    context: &'static xila::executable::ExecutableContext,
    graphics_manager: &'static graphics::Manager,
    window: OwnedWindow,
    browser: NonNull<FileBrowser>,
    running: bool,
}

impl FileManager {
    pub async fn new(context: &'static xila::executable::ExecutableContext) -> Result<Self> {
        let graphics_manager = context
            .graphics_manager
            .ok_or(Error::FailedToCreateObject)?;
        let mut guard = graphics_manager.lock().await;
        let mut window = guard.with_lvgl(|lvgl| graphics_manager.create_window(lvgl))??;
        let task = context.task_manager.get_current_task_identifier().await;
        let browser = match guard.with_lvgl(|_| unsafe {
            FileBrowser::new(
                window.as_object_mutable(),
                context.virtual_file_system,
                task,
                FileBrowserMode::Browse,
                "/",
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
        Ok(Self {
            context,
            graphics_manager,
            window,
            browser,
            running: true,
        })
    }

    pub async fn handle_events(&mut self) -> bool {
        let mut guard = self.graphics_manager.lock().await;
        while let Ok(Some(event)) = guard.with_lvgl(|lvgl| self.window.pop_event(lvgl)) {
            if event.code == EventKind::Delete || event.code == EventKind::CloseRequested {
                self.running = false;
            }
        }
        drop(guard);
        task::suspend(|ctx| {
            self.window.register_waker(ctx.waker());
            if let Some(mut guard) = self.graphics_manager.try_lock() {
                if guard
                    .with_lvgl(|lvgl| self.window.peek_event(lvgl))
                    .is_ok_and(|event| event.is_some())
                {
                    ctx.waker().wake_by_ref();
                }
            }
        })
        .await;
        self.running
    }

    pub fn browser(&self) -> NonNull<FileBrowser> {
        self.browser
    }

    pub fn context(&self) -> &'static xila::executable::ExecutableContext {
        self.context
    }
}
