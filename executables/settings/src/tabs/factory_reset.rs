use crate::error::Result;
use core::ffi::CStr;
use device::power::{Capabilities, GET_CAPABILITIES};
use xila::{
    authentication,
    executable::ExecutableContext,
    file_system::AccessFlags,
    graphics::{self, Event, EventKind, lvgl},
    internationalization::t,
    lifecycle::{self, Action},
    virtual_file_system::File,
};

pub(super) struct FactoryResetSection {
    open: *mut lvgl::lv_obj_t,
    confirmation: *mut lvgl::lv_obj_t,
    cancel: *mut lvgl::lv_obj_t,
    confirm: *mut lvgl::lv_obj_t,
    status: *mut lvgl::lv_obj_t,
    pending: bool,
}

impl FactoryResetSection {
    /// The caller holds the graphics lock and `parent` is live.
    pub(super) unsafe fn new(parent: *mut lvgl::lv_obj_t) -> Result<Self> {
        unsafe {
            let card = super::card(parent)?;
            let open = button(card, t!(c"factory_reset.title"))?;
            let confirmation = super::card(card)?;
            super::caption(confirmation, t!(c"factory_reset.warning"))?;
            let cancel = button(confirmation, t!(c"factory_reset.cancel"))?;
            let confirm = button(confirmation, t!(c"factory_reset.confirm"))?;
            lvgl::lv_obj_add_flag(confirmation, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN);
            let status = super::caption(card, c"")?;

            Ok(Self {
                open,
                confirmation,
                cancel,
                confirm,
                status,
                pending: false,
            })
        }
    }

    pub(super) fn handle_event(&mut self, event: &Event) -> bool {
        if event.code != EventKind::Clicked {
            return false;
        }
        // The widgets belong to the window and the event handler holds the graphics lock.
        unsafe {
            let hidden = lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN;
            if event.is_target(self.open) {
                lvgl::lv_label_set_text(self.status, c"".as_ptr());
                lvgl::lv_obj_remove_flag(self.confirmation, hidden);
            } else if !lvgl::lv_obj_has_flag(self.confirmation, hidden)
                && (event.is_target(self.cancel) || event.is_target(self.confirm))
            {
                self.pending = event.is_target(self.confirm);
                lvgl::lv_obj_add_flag(self.confirmation, hidden);
            } else {
                return false;
            }
        }
        true
    }

    /// Run the confirmed operation without holding the graphics lock.
    /// Return true when the lifecycle supervisor accepts the restart.
    pub(super) async fn run_pending(
        &mut self,
        context: &'static ExecutableContext,
        graphics_manager: &'static graphics::Manager,
    ) -> bool {
        if !core::mem::take(&mut self.pending) {
            return false;
        }
        let task = context.task_manager.get_current_task_identifier().await;
        let file_system = context.virtual_file_system;
        let can_restart = if lifecycle::SYSTEM.is_running()
            && let Ok(mut power) = File::open(
                file_system,
                task,
                lifecycle::POWER_DEVICE_PATH,
                AccessFlags::Write.into(),
            )
            .await
        {
            let capabilities = power.control(GET_CAPABILITIES, &()).await;
            power.close(file_system).await.is_ok()
                && capabilities
                    .is_ok_and(|flags| Capabilities(flags).contains(Capabilities::RESTART))
        } else {
            false
        };
        let status = if !can_restart {
            t!(c"factory_reset.restart_unavailable")
        } else {
            let reset = authentication::recovery::factory_reset(&authentication::Context {
                virtual_file_system: file_system,
                task_manager: context.task_manager,
                users_manager: context.users_manager,
                task,
            })
            .await;
            if let Err(error) = reset {
                xila::log::warning!("Factory reset stopped: {error}");
                t!(c"factory_reset.failed")
            } else if lifecycle::request(file_system, task, Action::Restart, 0)
                .await
                .is_ok()
            {
                return true;
            } else {
                t!(c"factory_reset.restart_manually")
            }
        };

        let _guard = graphics_manager.lock().await;
        // The widget is live until Settings closes the window.
        unsafe { lvgl::lv_label_set_text(self.status, status.as_ptr()) };
        false
    }
}

/// The caller holds the graphics lock and `parent` is live.
unsafe fn button(parent: *mut lvgl::lv_obj_t, text: &CStr) -> Result<*mut lvgl::lv_obj_t> {
    unsafe {
        let button = super::check(lvgl::lv_button_create(parent))?;
        lvgl::lv_obj_set_width(button, lvgl::lv_pct(100));
        let label = super::check(lvgl::lv_label_create(button))?;
        lvgl::lv_obj_set_width(label, lvgl::lv_pct(100));
        lvgl::lv_label_set_long_mode(label, lvgl::lv_label_long_mode_t_LV_LABEL_LONG_MODE_WRAP);
        lvgl::lv_label_set_text(label, text.as_ptr());
        lvgl::lv_obj_center(label);
        Ok(button)
    }
}
