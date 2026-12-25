//! The number of available package upgrades on the About tab.
//!
//! The Settings task runs the check beside its event wait, so the interface
//! stays responsive. A drop of the check closes its connection, so it stops when
//! the user leaves the tab or closes Settings.

use alloc::{boxed::Box, ffi::CString, format};
use core::{ffi::CStr, future::Future, pin::Pin, ptr::null_mut};
use embassy_futures::select::{Either, select};
use installer::{CheckError, count_upgrades};
use xila::{
    executable::ExecutableContext,
    graphics::{self, lvgl},
    internationalization::t,
};

type Check = Pin<Box<dyn Future<Output = core::result::Result<usize, CheckError>>>>;

pub(crate) struct UpgradeCount {
    context: &'static ExecutableContext,
    tab_view: *mut lvgl::lv_obj_t,
    tab: *mut lvgl::lv_obj_t,
    value: *mut lvgl::lv_obj_t,
    /// Whether the tab was shown at the last update: one opening starts one
    /// check.
    shown: bool,
    check: Option<Check>,
}

impl UpgradeCount {
    pub(crate) fn new(context: &'static ExecutableContext) -> Self {
        Self {
            context,
            tab_view: null_mut(),
            tab: null_mut(),
            value: null_mut(),
            shown: false,
            check: None,
        }
    }

    /// Use `value`, a label on `tab` of `tab_view`, to show the result.
    pub(crate) fn attach(
        &mut self,
        tab_view: *mut lvgl::lv_obj_t,
        tab: *mut lvgl::lv_obj_t,
        value: *mut lvgl::lv_obj_t,
    ) {
        self.tab_view = tab_view;
        self.tab = tab;
        self.value = value;
    }

    /// Start a check when the tab opens, and stop it when the user leaves the
    /// tab. The caller holds the graphics lock.
    pub(crate) fn update(&mut self) {
        // SAFETY: Settings owns the tab view, and the caller holds the lock.
        let shown = unsafe {
            lvgl::lv_tabview_get_tab_active(self.tab_view) as i32
                == lvgl::lv_obj_get_index(self.tab)
        };
        if shown == self.shown {
            return;
        }
        self.shown = shown;
        self.check = shown.then(|| Box::pin(count_upgrades(self.context)) as Check);
        if shown {
            self.set_text(t!(c"about.upgrades.checking"));
        }
    }

    /// Wait for `other` while the check runs. A completed check shows its result
    /// and ends the wait.
    pub(crate) async fn wait(
        &mut self,
        graphics_manager: &'static graphics::Manager,
        other: impl Future<Output = ()>,
    ) {
        let Some(check) = &mut self.check else {
            return other.await;
        };
        // The check is first: `other` can be ready at each wake of the task.
        if let Either::First(result) = select(check, other).await {
            self.check = None;
            let _guard = graphics_manager.lock().await;
            self.show(result);
        }
    }

    fn show(&mut self, result: core::result::Result<usize, CheckError>) {
        match result {
            Ok(0) => self.set_text(t!(c"about.upgrades.none")),
            Ok(count) => {
                if let Ok(count) = CString::new(format!("{count}")) {
                    self.set_text(&count);
                }
            }
            Err(CheckError::NoConnection) => self.set_text(t!(c"about.upgrades.no_connection")),
            Err(CheckError::Failed) => self.set_text(t!(c"about.upgrades.failed")),
        }
    }

    fn set_text(&mut self, text: &CStr) {
        // SAFETY: the label lives as long as Settings, and each caller holds the
        // graphics lock. LVGL copies the text.
        unsafe { lvgl::lv_label_set_text(self.value, text.as_ptr()) };
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[task::test]
    async fn the_check_runs_only_while_the_tab_is_shown() {
        let context = testing::initialize(true, false).await.context;
        let graphics = graphics::ffi_manager();
        let _guard = graphics.lock().await;
        // SAFETY: the guard holds the lock, and the default display exists.
        let (tab_view, tab, value) = unsafe {
            let tab_view = lvgl::lv_tabview_create(lvgl::lv_screen_active());
            lvgl::lv_tabview_add_tab(tab_view, c"first".as_ptr());
            let tab = lvgl::lv_tabview_add_tab(tab_view, c"second".as_ptr());
            (tab_view, tab, lvgl::lv_label_create(tab))
        };
        let mut upgrades = UpgradeCount::new(context);
        upgrades.attach(tab_view, tab, value);
        upgrades.update();
        assert!(upgrades.check.is_none());

        // SAFETY: the guard holds the lock, and the objects are live.
        unsafe { lvgl::lv_tabview_set_active(tab_view, 1, false) };
        upgrades.update();
        assert!(upgrades.check.is_some());
        // SAFETY: the label is live, and its text ends with a zero byte.
        let text = unsafe { CStr::from_ptr(lvgl::lv_label_get_text(value)) };
        assert_eq!(text, t!(c"about.upgrades.checking"));

        // SAFETY: the guard holds the lock, and the objects are live.
        unsafe { lvgl::lv_tabview_set_active(tab_view, 0, false) };
        upgrades.update();
        assert!(upgrades.check.is_none());
        // SAFETY: the guard holds the lock, and nothing uses the objects later.
        unsafe { lvgl::lv_obj_delete(tab_view) };
    }
}
