use alloc::{boxed::Box, ffi::CString, string::String};
use core::{
    convert::Infallible,
    ffi::CStr,
    fmt::Write,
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
    file_operations::{Files, Progress, Stage, split},
};

/// An operation that ends sooner shows no dialog.
const PROGRESS_PERIOD: Duration = Duration::from_millis(250);

impl FileManager {
    pub(super) async fn handle_action(&mut self) {
        if let Some(BrowseAction::Entry(path)) = self.take_action().await {
            // The action state is large. Allocate it only while an action runs.
            Box::pin(async {
                let progress = Progress::default();
                let result = self.choose_action(&path, &progress).await;
                self.show_result(result, &progress).await;
            })
            .await;
        }
    }

    async fn choose_action(&mut self, path: &str, progress: &Progress) -> Result<()> {
        let name = CString::new(split(path).1)?;
        let files = self.files(progress);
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
                self.follow(&name, t!("actions.deleting"), progress, deletion)
                    .await
                    .map_err(|error| {
                        if progress.stopped(error) {
                            crate::Error::DeletionCancelled
                        } else {
                            error.into()
                        }
                    })
            }
            DialogStatus::Button(2) => self.transfer(path, &name, progress).await,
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
        action: &str,
        progress: &Progress,
        operation: Pin<&mut impl Future<Output = T>>,
    ) -> T {
        let mut dialog = None;
        let result = match select(operation, self.watch(name, action, progress, &mut dialog)).await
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
        action: &str,
        progress: &Progress,
        dialog: &mut Option<Dialog>,
    ) -> Infallible {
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
            let message = describe(action, progress);
            let buttons = [DefaultButton::Cancel.label()];
            let options = DialogOptions {
                title: name,
                message: &message,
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
                    }
                    // A press on the button stays during a change of the message.
                    Some(dialog) if dialog.get_status(lvgl) == DialogStatus::Pending => {
                        dialog.set_message(lvgl, &message);
                    }
                    // The period that sees the click only cancels: the operation can end
                    // before the next one.
                    Some(dialog) => {
                        if progress.cancelled.replace(true) {
                            dialog.reset(lvgl, options)?;
                        }
                    }
                }
                Ok(())
            });
        }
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
                    let action = if move_entry {
                        t!("actions.moving")
                    } else {
                        t!("actions.copying")
                    };
                    let files = self.files(progress);
                    let transfer = pin!(files.transfer(path, &destination, move_entry));
                    return self.follow(name, action, progress, transfer).await;
                }
                Some(None) => return Ok(()),
                None => self.wait_for_window_event().await,
            }
        }
    }

    /// Tell what an operation left. A successful one shows nothing, but the deletion of a
    /// directory with content shows the number of removed entries.
    async fn show_result(&mut self, result: Result<()>, progress: &Progress) {
        let stage = progress.stage.get();
        // The entries of an incomplete copy are not a loss for the user.
        let removed = match stage {
            Stage::Cleanup => 0,
            _ => progress.removed.get(),
        };
        let (mut title, state, kind) = match result {
            Ok(()) if stage == Stage::Action && removed > 1 => (t!(c"actions.deleted"), "", None),
            Ok(()) => return,
            Err(error) => {
                // A closed window shows no dialog. The log then tells which tree is incomplete.
                if !self.running
                    && matches!(
                        error,
                        crate::Error::CopyRemains(_) | crate::Error::SourceRemains(_)
                    )
                {
                    xila::log::warning!("File Manager: {error}");
                }
                let interrupted = xila::io_error::Kind::Interrupted;
                let (state, kind) = match error {
                    crate::Error::FileSystem(kind) if stage == Stage::Cleanup => {
                        (t!("actions.copy_removed"), Some(kind))
                    }
                    crate::Error::FileSystem(kind) if removed > 0 => {
                        (t!("actions.deletion_incomplete"), Some(kind))
                    }
                    crate::Error::FileSystem(kind) => ("", Some(kind)),
                    crate::Error::SourceRemains(kind) => (t!("actions.source_remains"), Some(kind)),
                    crate::Error::CopyRemains(kind) => (t!("actions.copy_remains"), Some(kind)),
                    crate::Error::CopyCancelled => (t!("actions.copy_removed"), Some(interrupted)),
                    crate::Error::DeletionCancelled => {
                        (t!("actions.deletion_incomplete"), Some(interrupted))
                    }
                    _ => ("", None),
                };
                (t!(c"actions.failed"), state, kind)
            }
        };
        let mut message = String::from(state);
        // A write to a string does not fail.
        if removed > 0 {
            let _ = write!(
                message,
                "\n{}",
                t!("actions.deleted_items", count = removed)
            );
        }
        match kind {
            Some(kind) if progress.stopped(kind) => title = t!(c"actions.cancelled"),
            Some(kind) => {
                let _ = write!(message, "\n{kind}");
            }
            None => {}
        }
        let message = CString::new(message.trim_start()).ok();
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

/// The message of the dialog: the stage, its complete entries and the copied size.
fn describe(action: &str, progress: &Progress) -> CString {
    let stage = progress.stage.get();
    let title = match stage {
        Stage::Action => action,
        Stage::RemoveSource => t!("actions.removing_source"),
        Stage::Cleanup => t!("actions.removing_copy"),
    };
    let mut message = alloc::format!("{title}\n{}", t!("actions.items", count = progress.items()));
    // 32 bits hold the number of kibibytes of 4 TiB.
    let kibibytes = (progress.bytes.get() >> 10) as u32;
    if stage == Stage::Action && kibibytes > 0 {
        // A write to a string does not fail.
        let _ = write!(message, "\n{}", t!("actions.kibibytes", count = kibibytes));
    }
    CString::new(message).unwrap_or_default()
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
            shows(graphics, browser, c"message\nItems: 0").await;
            progress.copied.set(3);
            progress.bytes.set(5 * 1024 + 1);
            shows(graphics, browser, c"message\nItems: 3\n5 KiB").await;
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
            shows(graphics, browser, c"message\nItems: 3\n5 KiB").await;
            opened_again.set(true);
            let removal = c"Removing the incomplete copy…\nItems: 0";
            shows(graphics, browser, removal).await;
            removal_shown.set(true);
            core::future::pending::<()>().await;
        };
        let operation = pin!(async {
            run_until_cancelled(&progress).await;
            until(&opened_again).await;
            progress.stage.set(Stage::Cleanup);
            until(&removal_shown).await;
        });
        let follow = manager.follow(c"name", "message", &progress, operation);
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
            .follow(c"name", "message", &progress, operation)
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
            .follow(c"name", "message", &progress, operation)
            .await;
        assert!(progress.cancelled.get());
        assert!(!manager.running);
        // The result of the cancelled operation opens no dialog.
        manager
            .show_result(Err(crate::Error::CopyCancelled), &progress)
            .await;
        assert!(ends(&mut manager).await);
    }
}
