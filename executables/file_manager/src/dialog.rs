//! The dialogs of the File Manager and the dispatch of the browser actions.

use embassy_futures::select::{Either, select};
use xila::graphics::{
    EventKind, GraphicsGuard,
    file_browser::BrowseAction,
    modal_dialog::{Dialog, DialogOptions, DialogStatus},
};

use crate::{FileManager, Result};

impl FileManager {
    pub(super) async fn handle_action(&mut self) {
        match self.take_action().await {
            #[cfg(feature = "file-actions")]
            Some(BrowseAction::Entry(path)) => self.run_entry_action(&path).await,
            #[cfg(feature = "open-file")]
            Some(BrowseAction::Open(path)) => {
                // The search state is large. Allocate it only while a file opens.
                alloc::boxed::Box::pin(self.open_file(&path)).await;
                // Drop a tap that arrived during the open. Without this, a
                // double tap starts two times, or asks again after Cancel.
                let _ = self.take_action().await;
            }
            _ => {}
        }
    }

    pub(super) async fn dialog(&mut self, options: DialogOptions<'_>) -> Result<DialogStatus> {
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
    pub(super) fn process_window_events(&mut self, guard: &mut GraphicsGuard<'_>) -> bool {
        while let Ok(Some(event)) = guard.with_lvgl(|lvgl| self.window.pop_event(lvgl)) {
            if matches!(event.code, EventKind::Delete | EventKind::CloseRequested) {
                self.running = false;
            }
        }
        self.running
    }

    pub(super) async fn take_action(&mut self) -> Option<BrowseAction> {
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
}
