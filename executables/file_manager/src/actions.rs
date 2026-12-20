use alloc::{boxed::Box, ffi::CString, string::String};
use core::ffi::CStr;
use embassy_futures::select::{Either, select};
use embedded_i18n::t;
use xila::graphics::{
    EventKind, FileBrowserMode, FileBrowserStatus, GraphicsGuard,
    file_browser::BrowseAction,
    modal_dialog::{DefaultButton, Dialog, DialogOptions, DialogStatus},
};

use crate::{
    FileManager, Result,
    file_operations::{Files, split},
};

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
                        self.files().rename(path, &name).await.map_err(Into::into)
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
                self.files()
                    .delete(String::from(path))
                    .await
                    .map_err(Into::into)
            }
            DialogStatus::Button(2) => self.transfer(path, &name).await,
            _ => return Ok(()),
        };
        self.graphics_manager
            .with_lvgl(|lvgl| {
                // SAFETY: the graphics lock protects the window-owned browser.
                unsafe { self.browser.as_ref() }.refresh(lvgl);
                Ok(())
            })
            .await?;
        result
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

    fn files(&self) -> Files<'static> {
        Files(self.context().virtual_file_system, self.task)
    }

    async fn transfer(&mut self, path: &str, name: &CStr) -> Result<()> {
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
                    return self.files().transfer(path, &destination, move_entry).await;
                }
                Some(None) => return Ok(()),
                None => self.wait_for_window_event().await,
            }
        }
    }

    async fn show_error(&mut self, error: crate::Error) {
        let (remaining, kind) = match error {
            crate::Error::FileSystem(kind) => ("", Some(kind)),
            crate::Error::SourceRemains(kind) => (t!("actions.source_remains"), Some(kind)),
            crate::Error::CopyRemains(kind) => (t!("actions.copy_remains"), Some(kind)),
            _ => ("", None),
        };
        let message = kind.and_then(|kind| {
            let separator = if remaining.is_empty() { "" } else { "\n" };
            CString::new(alloc::format!("{remaining}{separator}{kind}")).ok()
        });
        let _ = self
            .dialog(DialogOptions {
                title: t!(c"actions.failed"),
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
