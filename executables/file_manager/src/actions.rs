use alloc::{boxed::Box, ffi::CString, string::String};
use core::{
    convert::Infallible,
    ffi::CStr,
    pin::{Pin, pin},
    time::Duration,
};
use embassy_futures::select::{Either, select};
use embedded_i18n::t;
use xila::{
    graphics::{
        EventKind, FileBrowserMode, FileBrowserStatus, GraphicsGuard,
        file_browser::BrowseAction,
        modal_dialog::{DefaultButton, Dialog, DialogOptions, DialogStatus},
    },
    task,
};

use crate::{
    FileManager, Result,
    file_operations::{Files, Progress, split},
};

/// An operation that ends sooner shows no dialog.
const PROGRESS_PERIOD: Duration = Duration::from_millis(250);

impl FileManager {
    pub(super) async fn handle_action(&mut self) {
        if let Some(BrowseAction::Entry(path)) = self.take_action().await {
            // The action state is large. Allocate it only while an action runs.
            Box::pin(async {
                if let Err(error) = self.choose_action(&path).await {
                    self.show_error(error).await;
                }
            })
            .await;
        }
    }

    async fn choose_action(&mut self, path: &str) -> Result<()> {
        let name = CString::new(split(path).1)?;
        let progress = Progress::default();
        let files = self.files(&progress);
        let result = match self
            .dialog(DialogOptions {
                title: &name,
                message: c"",
                buttons: &[
                    t!(c"actions.rename"),
                    t!(c"actions.delete"),
                    t!(c"actions.transfer"),
                ],
                destructive: false,
            })
            .await?
        {
            DialogStatus::Button(0) => {
                self.graphics_manager
                    .with_lvgl(|lvgl| {
                        // SAFETY: the graphics lock protects the window-owned browser.
                        unsafe { self.browser.as_ref() }.request_name(
                            lvgl,
                            &name,
                            t!(c"actions.new_name"),
                        )
                    })
                    .await?;
                match self.next_browser_action().await {
                    Some(BrowseAction::Name(Some(name))) => {
                        files.rename(path, &name).await.map_err(Into::into)
                    }
                    // A long press before the name field opened. Close the field.
                    Some(BrowseAction::Entry(_)) => return self.close_name_field().await,
                    _ => return Ok(()),
                }
            }
            DialogStatus::Button(1) => {
                if self
                    .dialog(DialogOptions {
                        title: &name,
                        message: t!(c"actions.confirm_delete"),
                        buttons: &[DefaultButton::Cancel.label(), t!(c"actions.delete")],
                        destructive: true,
                    })
                    .await?
                    != DialogStatus::Button(1)
                {
                    return Ok(());
                }
                // Pinned here: the future of the action then holds the operation only once.
                let deletion = pin!(files.delete(String::from(path)));
                self.follow(&name, t!(c"actions.deleting"), &progress, deletion)
                    .await
                    .map_err(|error| {
                        if progress.stopped(error) {
                            crate::Error::DeletionCancelled
                        } else {
                            error.into()
                        }
                    })
            }
            DialogStatus::Button(2) => self.transfer(path, &name, &progress).await,
            _ => return Ok(()),
        };
        // A window that ends during the operation can have deleted the browser.
        if self.running {
            self.graphics_manager
                .with_lvgl(|lvgl| {
                    // SAFETY: the graphics lock protects the window-owned browser.
                    unsafe { self.browser.as_ref() }.refresh(lvgl);
                    Ok(())
                })
                .await?;
        }
        result
    }

    /// Run `operation`. While it takes long, a dialog shows it and can cancel it.
    async fn follow<T>(
        &mut self,
        name: &CStr,
        message: &CStr,
        progress: &Progress,
        operation: Pin<&mut impl Future<Output = T>>,
    ) -> T {
        let mut dialog = None;
        let result = match select(operation, self.watch(name, message, progress, &mut dialog)).await
        {
            Either::First(result) => result,
            Either::Second(never) => match never {},
        };
        if let Some(dialog) = dialog {
            let mut guard = self.graphics_manager.lock().await;
            let _ = guard.with_lvgl(|lvgl| dialog.delete(lvgl));
        }
        result
    }

    /// Show the dialog of an operation. Its button, the end of the window and a stop request
    /// cancel the operation, which then ends on its own.
    async fn watch(
        &mut self,
        name: &CStr,
        message: &CStr,
        progress: &Progress,
        dialog: &mut Option<Dialog>,
    ) -> Infallible {
        // Whether the dialog shows the removal of an incomplete copy.
        let mut removing = false;
        loop {
            task::Manager::sleep(PROGRESS_PERIOD).await;
            let mut guard = self.graphics_manager.lock().await;
            // A stop request ends the application: no dialog follows the operation.
            if self.context().task_manager.termination_requested(self.task) {
                self.running = false;
            }
            if !self.process_window_events(&mut guard) {
                progress.cancelled.set(true);
                continue;
            }
            let cleanup = progress.cleanup.get();
            let buttons = [DefaultButton::Cancel.label()];
            let options = DialogOptions {
                title: name,
                message: if cleanup {
                    t!(c"actions.removing_copy")
                } else {
                    message
                },
                buttons: &buttons,
                destructive: false,
            };
            // A failed dialog is tried again after the next period.
            let _ = guard.with_lvgl(|lvgl| -> xila::graphics::Result<()> {
                match dialog {
                    None => {
                        // SAFETY: the window owns the new dialog and stays live.
                        let new = unsafe { Dialog::create(lvgl, self.window.as_object(), options) };
                        *dialog = Some(new?);
                        removing = cleanup;
                    }
                    Some(dialog) => {
                        let closed = dialog.get_status(lvgl) != DialogStatus::Pending;
                        // The period that sees the click only cancels: the operation can end
                        // before the next one.
                        if closed && !progress.cancelled.replace(true) {
                            return Ok(());
                        }
                        if closed || cleanup != removing {
                            dialog.reset(lvgl, options)?;
                            removing = cleanup;
                        }
                    }
                }
                Ok(())
            });
        }
    }

    async fn close_name_field(&mut self) -> Result<()> {
        self.graphics_manager
            .with_lvgl(|lvgl| {
                // SAFETY: the graphics lock protects the browser. The owned
                // directory survives the reset.
                let browser = unsafe { self.browser.as_ref() };
                let directory = String::from(unsafe { browser.directory() }.unwrap_or("/"));
                unsafe { browser.reset(lvgl, FileBrowserMode::Browse, &directory) }
            })
            .await?;
        Ok(())
    }

    fn files<'a>(&self, progress: &'a Progress) -> Files<'a> {
        Files(self.context().virtual_file_system, self.task, progress)
    }

    async fn transfer(&mut self, path: &str, name: &CStr, progress: &Progress) -> Result<()> {
        let move_entry = match self
            .dialog(DialogOptions {
                title: name,
                message: t!(c"actions.choose_destination"),
                buttons: &[
                    DefaultButton::Cancel.label(),
                    t!(c"actions.copy"),
                    t!(c"actions.move"),
                ],
                destructive: false,
            })
            .await?
        {
            DialogStatus::Button(1) => false,
            DialogStatus::Button(2) => true,
            _ => return Ok(()),
        };
        let original = self
            .graphics_manager
            .with_lvgl(|lvgl| {
                // SAFETY: the graphics lock protects the browser. The owned
                // original directory survives reset and the picker events.
                let browser = unsafe { self.browser.as_ref() };
                let original = String::from(unsafe { browser.directory() }.unwrap_or("/"));
                unsafe { browser.reset(lvgl, FileBrowserMode::Directory, &original) }?;
                Ok(original)
            })
            .await?;
        loop {
            // The block releases the graphics lock before the next await.
            let selected = {
                let mut guard = self.graphics_manager.lock().await;
                if !self.process_window_events(&mut guard) {
                    return Ok(());
                }
                guard.with_lvgl(|lvgl| -> xila::graphics::Result<_> {
                    // SAFETY: the browser is live under its owning window.
                    let browser = unsafe { self.browser.as_ref() };
                    if browser.status() == FileBrowserStatus::Pending {
                        return Ok(None);
                    }
                    let destination = unsafe { browser.selected_path() }.map(String::from);
                    unsafe { browser.reset(lvgl, FileBrowserMode::Browse, &original) }?;
                    Ok(Some(destination))
                })??
            };
            match selected {
                Some(Some(destination)) => {
                    let message = if move_entry {
                        t!(c"actions.moving")
                    } else {
                        t!(c"actions.copying")
                    };
                    let files = self.files(progress);
                    let transfer = pin!(files.transfer(path, &destination, move_entry));
                    return self.follow(name, message, progress, transfer).await;
                }
                Some(None) => return Ok(()),
                None => self.wait_for_window_event().await,
            }
        }
    }

    async fn show_error(&mut self, error: crate::Error) {
        // A closed window shows no dialog. The log then tells that a part of a copy remains.
        if let (false, crate::Error::CopyRemains(kind)) = (self.running, &error) {
            xila::log::warning!("File Manager: a part of the copy remains: {kind}");
        }
        let mut title = t!(c"actions.failed");
        let (remaining, kind) = match error {
            crate::Error::FileSystem(kind) => ("", Some(kind)),
            // Only a cancellation gives `Interrupted`.
            crate::Error::SourceRemains(xila::io_error::Kind::Interrupted) => {
                title = t!(c"actions.cancelled");
                (t!("actions.source_remains"), None)
            }
            crate::Error::SourceRemains(kind) => (t!("actions.source_remains"), Some(kind)),
            crate::Error::CopyRemains(kind) => (t!("actions.copy_remains"), Some(kind)),
            crate::Error::CopyCancelled => {
                title = t!(c"actions.cancelled");
                (t!("actions.cancelled_copy"), None)
            }
            crate::Error::DeletionCancelled => {
                title = t!(c"actions.cancelled");
                (t!("actions.cancelled_deletion"), None)
            }
            _ => ("", None),
        };
        let message = match kind {
            Some(kind) => {
                let separator = if remaining.is_empty() { "" } else { "\n" };
                alloc::format!("{remaining}{separator}{kind}")
            }
            None => remaining.into(),
        };
        let message = CString::new(message).ok();
        let _ = self
            .dialog(DialogOptions {
                title,
                message: message.as_deref().unwrap_or(c""),
                buttons: &[DefaultButton::Ok.label()],
                destructive: false,
            })
            .await;
    }

    async fn dialog(&mut self, options: DialogOptions<'_>) -> Result<DialogStatus> {
        if !self.running {
            return Ok(DialogStatus::Cancelled);
        }
        let mut dialog = self
            .graphics_manager
            .with_lvgl(|lvgl| {
                // SAFETY: the window owns the new dialog and stays live.
                unsafe { Dialog::create(lvgl, self.window.as_object(), options) }
            })
            .await?;
        let result = loop {
            if let Either::First(result) = select(dialog.wait(), self.wait_for_window_event()).await
            {
                break result;
            }
            let mut guard = self.graphics_manager.lock().await;
            if !self.process_window_events(&mut guard) {
                break DialogStatus::Cancelled;
            }
        };
        let mut guard = self.graphics_manager.lock().await;
        guard.with_lvgl(|lvgl| dialog.delete(lvgl))?;
        if self.process_window_events(&mut guard) {
            Ok(result)
        } else {
            Ok(DialogStatus::Cancelled)
        }
    }

    /// Drain the window events. Returns whether the window stays open.
    fn process_window_events(&mut self, guard: &mut GraphicsGuard<'_>) -> bool {
        while let Ok(Some(event)) = guard.with_lvgl(|lvgl| self.window.pop_event(lvgl)) {
            if matches!(event.code, EventKind::Delete | EventKind::CloseRequested) {
                self.running = false;
            }
        }
        self.running
    }

    async fn take_action(&mut self) -> Option<BrowseAction> {
        if !self.running {
            return None;
        }
        self.graphics_manager
            .with_lvgl(|lvgl| {
                // SAFETY: the graphics lock protects the window-owned browser.
                Ok(unsafe { self.browser.as_ref() }.take_action(lvgl))
            })
            .await
            .ok()?
    }

    async fn next_browser_action(&mut self) -> Option<BrowseAction> {
        while self.running {
            if let Some(action) = self.take_action().await {
                return Some(action);
            }
            self.wait_for_window_event().await;
            let mut guard = self.graphics_manager.lock().await;
            self.process_window_events(&mut guard);
        }
        None
    }
}

#[cfg(all(
    test,
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
mod tests {
    use super::*;
    use core::cell::Cell;
    use embassy_futures::{
        select::{Either3, select3},
        yield_now,
    };
    use xila::graphics::lvgl::*;

    /// An operation that ends only when it is cancelled.
    async fn run_until_cancelled(progress: &Progress) {
        while !progress.cancelled.get() {
            yield_now().await;
        }
    }

    /// Whether `handle_events` reports the end of the application and does not wait for an event.
    async fn ends(manager: &mut FileManager) -> bool {
        let limit = task::Manager::sleep(Duration::from_secs(2));
        matches!(
            select(manager.handle_events(), limit).await,
            Either::First(false)
        )
    }

    async fn until(flag: &Cell<bool>) {
        while !flag.get() {
            yield_now().await;
        }
    }

    /// The message box of the dialog. A closed dialog has none.
    ///
    /// # Safety
    /// The caller must hold the graphics lock. `browser` must be live.
    unsafe fn message_box(browser: *mut lv_obj_t) -> Option<*mut lv_obj_t> {
        // SAFETY: the dialog is the last child of the window, which holds the browser.
        unsafe {
            let backdrop = lv_obj_get_child(lv_obj_get_parent(browser), -1);
            if backdrop == browser {
                return None;
            }
            Some(lv_obj_get_child(backdrop, 0)).filter(|child| !child.is_null())
        }
    }

    /// Wait until the dialog shows `text`.
    async fn shows(graphics: &xila::graphics::Manager, browser: *mut lv_obj_t, text: &CStr) {
        loop {
            let shown = graphics
                .with_lvgl(|_| {
                    // SAFETY: the graphics lock protects the window and the dialog.
                    Ok(unsafe {
                        message_box(browser).is_some_and(|message_box| {
                            let label = lv_obj_get_child(lv_msgbox_get_content(message_box), 0);
                            CStr::from_ptr(lv_label_get_text(label)) == text
                        })
                    })
                })
                .await
                .unwrap();
            if shown {
                return;
            }
            task::Manager::sleep(Duration::from_millis(5)).await;
        }
    }

    #[task::test]
    async fn the_dialog_the_window_and_a_stop_request_cancel_an_operation() {
        let context = testing::initialize(true, false).await.context;
        let graphics = context.graphics_manager.unwrap();
        let mut manager = FileManager::new(context, "/").await.unwrap();
        let browser: *mut lv_obj_t = manager.browser().as_ptr().cast();

        // The button cancels the operation. The dialog opens again, and then shows the removal
        // of an incomplete copy.
        let progress = Progress::default();
        let opened_again = Cell::new(false);
        let removal_shown = Cell::new(false);
        let user = async {
            shows(graphics, browser, c"message").await;
            graphics
                .with_lvgl(|_| {
                    // SAFETY: the graphics lock protects the window and the dialog.
                    unsafe {
                        let footer = lv_msgbox_get_footer(message_box(browser).unwrap());
                        lv_obj_send_event(
                            lv_obj_get_child(footer, 0),
                            lv_event_code_t_LV_EVENT_CLICKED,
                            core::ptr::null_mut(),
                        );
                    }
                    Ok(())
                })
                .await
                .unwrap();
            shows(graphics, browser, c"message").await;
            opened_again.set(true);
            shows(graphics, browser, t!(c"actions.removing_copy")).await;
            removal_shown.set(true);
            core::future::pending::<()>().await;
        };
        let operation = pin!(async {
            run_until_cancelled(&progress).await;
            until(&opened_again).await;
            progress.cleanup.set(true);
            until(&removal_shown).await;
        });
        let follow = manager.follow(c"name", c"message", &progress, operation);
        let limit = task::Manager::sleep(Duration::from_secs(5));
        assert!(matches!(
            select3(follow, user, limit).await,
            Either3::First(())
        ));
        assert!(manager.running);

        // The close of the window cancels the operation, and the application then ends.
        let progress = Progress::default();
        let identifier = manager.window.get_identifier();
        graphics
            .with_lvgl(|lvgl| graphics.send_window_close_request(lvgl, identifier))
            .await
            .unwrap();
        let operation = pin!(run_until_cancelled(&progress));
        manager
            .follow(c"name", c"message", &progress, operation)
            .await;
        assert!(progress.cancelled.get());
        assert!(!manager.running);
        assert!(ends(&mut manager).await);

        // A stop request does the same. The task keeps the request, so this case is the last.
        let mut manager = FileManager::new(context, "/").await.unwrap();
        context
            .task_manager
            .send_signal(manager.task, task::signal::Signal::Termination)
            .unwrap();
        let progress = Progress::default();
        let operation = pin!(run_until_cancelled(&progress));
        manager
            .follow(c"name", c"message", &progress, operation)
            .await;
        assert!(progress.cancelled.get());
        assert!(!manager.running);
        // The result of the cancelled operation opens no dialog.
        manager.show_error(crate::Error::CopyCancelled).await;
        assert!(ends(&mut manager).await);
    }
}
