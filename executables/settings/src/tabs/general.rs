use crate::error::Result;
use xila::graphics::{Event, lvgl};
use xila::internationalization::t;

use super::time_zone::TimeZoneSection;

pub struct GeneralTab {
    #[cfg(feature = "factory-reset")]
    factory_reset: Option<super::factory_reset::FactoryResetSection>,
    #[cfg(feature = "factory-reset")]
    context: &'static xila::executable::ExecutableContext,
    tab_view: *mut lvgl::lv_obj_t,
    tab_container: *mut lvgl::lv_obj_t,
    /// Boxed: the section is the largest part of the Settings tabs.
    time_zone: alloc::boxed::Box<TimeZoneSection>,
}

impl GeneralTab {
    /// The position of the tab in the tab view.
    const INDEX: u32 = 0;

    pub fn new(context: &'static xila::executable::ExecutableContext) -> Self {
        Self {
            #[cfg(feature = "factory-reset")]
            factory_reset: None,
            #[cfg(feature = "factory-reset")]
            context,
            tab_view: core::ptr::null_mut(),
            tab_container: core::ptr::null_mut(),
            time_zone: alloc::boxed::Box::new(TimeZoneSection::new(context)),
        }
    }

    pub async fn create_ui(
        &mut self,
        parent_tabview: *mut lvgl::lv_obj_t,
    ) -> Result<*mut lvgl::lv_obj_t> {
        let tab_container =
            unsafe { lvgl::lv_tabview_add_tab(parent_tabview, t!(c"tabs.general").as_ptr()) };

        if tab_container.is_null() {
            return Err(crate::error::Error::FailedToCreateUiElement);
        }

        self.tab_view = parent_tabview;
        self.tab_container = tab_container;

        // The language is fixed at build time; show it until it can be changed.
        unsafe {
            super::setup_page(tab_container);
            let row = super::setting_row(tab_container, t!(c"general.fields.language"))?;
            let locale = alloc::ffi::CString::new(xila::internationalization::locale!())?;
            let value = super::check(lvgl::lv_label_create(row))?;
            lvgl::lv_label_set_text(value, locale.as_ptr());
            lvgl::lv_obj_set_style_text_opa(value, super::MUTED, 0);
            self.time_zone.create_ui(tab_container).await?;
            #[cfg(feature = "factory-reset")]
            {
                let task = self
                    .context
                    .task_manager
                    .get_current_task_identifier()
                    .await;
                if self.context.task_manager.get_user(task).await
                    == Ok(xila::users::UserIdentifier::ROOT)
                {
                    self.factory_reset = Some(super::factory_reset::FactoryResetSection::new(
                        tab_container,
                    )?);
                }
            }
        }

        Ok(tab_container)
    }

    /// Whether the tab is shown, so that its clock preview needs updates.
    pub fn is_active(&self) -> bool {
        !self.tab_view.is_null()
            // SAFETY: the tab view is live and the caller holds the graphics lock.
            && unsafe { lvgl::lv_tabview_get_tab_active(self.tab_view) } == Self::INDEX
    }

    /// Update the local time preview. The caller holds the graphics lock.
    pub fn refresh(&mut self) {
        self.time_zone.refresh();
    }

    pub async fn handle_event(&mut self, event: &Event) -> bool {
        #[cfg(feature = "factory-reset")]
        if let Some(section) = &mut self.factory_reset
            && section.handle_event(event)
        {
            return true;
        }
        self.time_zone.handle_event(event)
    }

    /// Run a confirmed factory reset after releasing the graphics lock.
    #[cfg(feature = "factory-reset")]
    pub async fn run_pending_factory_reset(
        &mut self,
        graphics_manager: &'static xila::graphics::Manager,
    ) -> bool {
        if let Some(section) = &mut self.factory_reset {
            return section.run_pending(self.context, graphics_manager).await;
        }
        false
    }

    /// Store a time zone that an event asked for. The caller must not hold the
    /// graphics lock.
    pub async fn save_pending(&mut self, graphics_manager: &'static xila::graphics::Manager) {
        if self.time_zone.has_pending_save() {
            self.time_zone.save_pending(graphics_manager).await;
        }
    }
}

#[cfg(all(test, target_os = "linux", feature = "factory-reset"))]
pub(crate) mod tests {
    use super::*;
    use xila::{executable::ExecutableContext, graphics, users::UserIdentifier};

    pub(crate) async fn exercise_factory_reset(
        context: &'static ExecutableContext,
        graphics: &'static graphics::Manager,
    ) {
        let manager = context.task_manager;
        let task = manager.get_current_task_identifier().await;
        let lock = graphics.lock().await;
        let tab_view = unsafe { lvgl::lv_tabview_create(lvgl::lv_screen_active()) };
        let mut user_tab = GeneralTab::new(context);
        manager
            .set_user(task, UserIdentifier::new(42))
            .await
            .unwrap();
        user_tab.create_ui(tab_view).await.unwrap();
        assert!(user_tab.factory_reset.is_none());

        manager.set_user(task, UserIdentifier::ROOT).await.unwrap();
        let mut root_tab = GeneralTab::new(context);
        root_tab.create_ui(tab_view).await.unwrap();
        let section = root_tab
            .factory_reset
            .as_mut()
            .expect("root can see the reset entry");
        drop(lock);

        super::super::factory_reset::tests::exercise_confirmation(section, context, graphics).await;

        let _lock = graphics.lock().await;
        unsafe { lvgl::lv_obj_delete(tab_view) };
    }
}
