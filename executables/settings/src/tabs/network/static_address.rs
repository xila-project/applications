//! The IPv4 page of an interface: a static address, or DHCP.
//!
//! The values apply to the running network stack. Core then stores them for the
//! next start, if its `network_persistent_configuration` feature is on and the
//! user is root. If not, a restart returns to the configuration of the start.
//! The DHCP button is the way back from a wrong address.

use super::{can_change, open_interface};
use crate::{Error, Result};
use alloc::{format, string::String};
use core::{ffi::CStr, ptr::null_mut};
use xila::{
    executable::ExecutableContext,
    file_system::AccessFlags,
    graphics::{self, Event, EventKind, lvgl},
    internationalization::t,
    log,
    virtual_file_system::File,
};
pub(super) use xila_network_control::static_address::Request;
use xila_network_control::static_address::{
    Configuration, Invalid, apply, can_save, check, read, save_configuration,
};

/// The widgets of the page. The panel that holds them deletes them.
pub(super) struct AddressPanel {
    mode: *mut lvgl::lv_obj_t,
    pub(super) fields: [*mut lvgl::lv_obj_t; 3],
    apply: *mut lvgl::lv_obj_t,
    dhcp: *mut lvgl::lv_obj_t,
    status: *mut lvgl::lv_obj_t,
    pub(super) request: Option<Request>,
    can_save: bool,
}

/// The present configuration of an interface.
pub(super) struct Present {
    configuration: Configuration,
    can_change: bool,
    can_save: bool,
}

impl Present {
    /// The caller must not hold the graphics lock.
    pub(super) async fn read(
        context: &ExecutableContext,
        file: &mut File<'_>,
    ) -> xila::io_error::Result<Self> {
        Ok(Self {
            configuration: read(file).await?,
            can_change: can_change(file),
            can_save: can_save(context, file).await?,
        })
    }
}

fn check_object(object: *mut lvgl::lv_obj_t) -> Result<*mut lvgl::lv_obj_t> {
    if object.is_null() {
        Err(Error::FailedToCreateObject)
    } else {
        Ok(object)
    }
}

/// LVGL copies the text.
unsafe fn set_text(label: *mut lvgl::lv_obj_t, text: &CStr) {
    unsafe { lvgl::lv_label_set_text(label, text.as_ptr()) };
}

unsafe fn wrapped_label(parent: *mut lvgl::lv_obj_t) -> Result<*mut lvgl::lv_obj_t> {
    unsafe {
        let label = check_object(lvgl::lv_label_create(parent))?;
        lvgl::lv_obj_set_width(label, lvgl::lv_pct(100));
        lvgl::lv_label_set_long_mode(label, lvgl::lv_label_long_mode_t_LV_LABEL_LONG_MODE_WRAP);
        Ok(label)
    }
}

unsafe fn button(parent: *mut lvgl::lv_obj_t, text: &CStr) -> Result<*mut lvgl::lv_obj_t> {
    unsafe {
        let button = check_object(lvgl::lv_button_create(parent))?;
        set_text(check_object(lvgl::lv_label_create(button))?, text);
        Ok(button)
    }
}

impl AddressPanel {
    /// Fill `page`, which is live. The caller holds the graphics lock.
    pub(super) fn new(page: *mut lvgl::lv_obj_t, present: &Present) -> Result<Self> {
        let configuration = present.configuration;
        unsafe {
            lvgl::lv_obj_set_flex_flow(page, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_COLUMN);
            // A low window has no space for the margin of the theme below a
            // result of three lines.
            lvgl::lv_obj_set_style_pad_bottom(page, graphics::page::pixels(4), 0);
            let mode = check_object(lvgl::lv_label_create(page))?;
            if present.can_change && !present.can_save {
                // Above the fields, so that a user sees it before **Apply**.
                let note = wrapped_label(page)?;
                set_text(note, t!(c"network.address.not_saved"));
            }

            let texts = [
                configuration
                    .address
                    .map(|(address, prefix)| format!("{address}/{prefix}\0")),
                configuration.gateway.map(|gateway| format!("{gateway}\0")),
                configuration
                    .name_server
                    .map(|server| format!("{server}\0")),
            ];
            let labels = [
                t!(c"network.fields.address"),
                t!(c"network.fields.gateway"),
                t!(c"network.fields.dns_server"),
            ];
            let mut fields = [null_mut(); 3];
            for ((field, label), text) in fields.iter_mut().zip(labels).zip(texts) {
                set_text(check_object(lvgl::lv_label_create(page))?, label);
                *field = check_object(lvgl::lv_textarea_create(page))?;
                lvgl::lv_textarea_set_one_line(*field, true);
                lvgl::lv_textarea_set_max_length(*field, 18);
                lvgl::lv_obj_set_width(*field, lvgl::lv_pct(100));
                if let Some(text) = text {
                    lvgl::lv_textarea_set_text(*field, text.as_ptr().cast());
                }
            }

            let apply = button(page, t!(c"actions.apply"))?;
            let dhcp = button(page, t!(c"network.address.use_dhcp"))?;
            if !present.can_change {
                for object in fields.into_iter().chain([apply, dhcp]) {
                    lvgl::lv_obj_add_state(object, lvgl::lv_state_t_LV_STATE_DISABLED);
                }
            }
            // For results only.
            let status = wrapped_label(page)?;

            let panel = Self {
                mode,
                fields,
                apply,
                dhcp,
                status,
                request: None,
                can_save: present.can_save,
            };
            panel.show_mode(configuration.dhcp);
            set_text(status, c"");
            Ok(panel)
        }
    }

    unsafe fn show_mode(&self, dhcp: bool) {
        let text = if dhcp {
            t!(c"network.address.mode_dhcp")
        } else {
            t!(c"network.address.mode_static")
        };
        unsafe { set_text(self.mode, text) };
    }

    /// Show a result and scroll to it, because the display can be too small to
    /// show it with the buttons. Without a text, the mode is the result.
    unsafe fn show_result(&self, text: &CStr) {
        let result = if text.is_empty() {
            self.mode
        } else {
            self.status
        };
        unsafe {
            set_text(self.status, text);
            lvgl::lv_obj_scroll_to_view(result, false);
        }
    }

    fn field(&self, index: usize) -> String {
        // SAFETY: the fields live as long as the panel, and the caller of
        // `handle_event` holds the graphics lock.
        let text = unsafe { CStr::from_ptr(lvgl::lv_textarea_get_text(self.fields[index])) };
        String::from_utf8_lossy(text.to_bytes()).into_owned()
    }

    /// The caller holds the graphics lock.
    pub(super) fn handle_event(&mut self, event: &Event) {
        if event.code != EventKind::Clicked {
            return;
        }
        if event.is_target(self.dhcp) {
            self.request = Some(Request::Dhcp);
        } else if event.is_target(self.apply) {
            match check(&self.field(0), &self.field(1), &self.field(2)) {
                Ok(request) => self.request = Some(request),
                Err(invalid) => {
                    let text = match invalid {
                        Invalid::Address => t!(c"network.address.invalid_address"),
                        Invalid::Gateway => t!(c"network.address.invalid_gateway"),
                        Invalid::GatewayOutside => t!(c"network.address.gateway_outside"),
                        Invalid::NameServer => t!(c"network.address.invalid_server"),
                    };
                    // SAFETY: as in `field`.
                    unsafe { self.show_result(text) };
                }
            }
        }
    }

    /// Apply a request, save it if possible, and show the result. The caller
    /// must not hold the graphics lock.
    pub(super) async fn apply_request(
        &mut self,
        request: Request,
        context: &ExecutableContext,
        interface: &str,
        graphics_manager: &'static xila::graphics::Manager,
    ) {
        let virtual_file_system = context.virtual_file_system;
        let (mut present, mut saved) = (None, None);
        let result: Result<()> = async {
            let mut file =
                open_interface(virtual_file_system, interface, AccessFlags::READ_WRITE).await?;
            let result = apply(&mut file, request).await;
            // Core stores the present values: save them immediately.
            if result.is_ok()
                && self.can_save
                && let Some(result) = save_configuration(context, interface).await
            {
                if let Err(error) = &result {
                    log::error!("Failed to save the address of {}: {:?}", interface, error);
                }
                saved = Some(result.is_ok());
            }
            // Also after an error: the page shows what the interface now has.
            present = read(&mut file).await.ok();
            // The result is the one of the request: its values stay active.
            if let Err(error) = file.close(virtual_file_system).await {
                log::warning!("Failed to close the network interface: {:?}", error);
            }
            result?;
            Ok(())
        }
        .await;
        if let Err(error) = &result {
            log::error!("Failed to set the address of {}: {:?}", interface, error);
        }
        let _guard = graphics_manager.lock().await;
        // SAFETY: the guard holds the lock, and `&mut self` keeps the panel.
        unsafe {
            if let Some(present) = present {
                self.show_mode(present.dhcp);
            }
            if result.is_ok() && request == Request::Dhcp {
                // The static values are not the present ones.
                for field in self.fields {
                    lvgl::lv_textarea_set_text(field, c"".as_ptr());
                }
            }
            let text = match &result {
                Ok(()) if saved == Some(false) => t!(c"network.address.save_failed"),
                Ok(()) if request == Request::Dhcp => c"",
                Ok(()) if saved.is_some() => t!(c"network.address.saved"),
                Ok(()) => t!(c"network.address.applied"),
                Err(_) if present.is_some_and(|present| present.dhcp) => {
                    t!(c"network.address.failed_dhcp")
                }
                Err(_) => t!(c"network.address.failed"),
            };
            self.show_result(text);
        }
    }

    /// Check that the controls follow the access of the user. The caller holds
    /// the graphics lock.
    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn assert_can_change(&self, expected: bool) {
        for object in self.fields.into_iter().chain([self.apply, self.dhcp]) {
            // SAFETY: the caller holds the graphics lock, and the panel is live.
            let disabled =
                unsafe { lvgl::lv_obj_has_state(object, lvgl::lv_state_t_LV_STATE_DISABLED) };
            assert_eq!(disabled, !expected);
        }
    }

    /// Check that the page scrolls to an error and to the mode. The caller
    /// holds the graphics lock.
    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn assert_results_are_visible(&mut self) {
        let assert_visible = |object, name| unsafe {
            let [mut area, mut page] = [lvgl::lv_area_t::default(); 2];
            lvgl::lv_obj_get_coords(object, &mut area);
            lvgl::lv_obj_get_coords(lvgl::lv_obj_get_parent(object), &mut page);
            let display = lvgl::lv_display_get_default();
            assert!(
                area.y1 >= page.y1 && area.y2 <= page.y2 && area.y1 < area.y2,
                "{name}, {}x{} at {}: {area:?} in {page:?}",
                lvgl::lv_display_get_horizontal_resolution(display),
                lvgl::lv_display_get_vertical_resolution(display),
                lvgl::lv_display_get_dpi(display),
            );
        };
        unsafe { lvgl::lv_textarea_set_text(self.fields[0], c"router".as_ptr()) };
        self.handle_event(&Event::new(EventKind::Clicked, self.apply, None));
        assert_eq!(self.request, None);
        assert_visible(self.status, "status");
        unsafe { self.show_result(c"") };
        assert_visible(self.mode, "mode");
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use core::net::Ipv4Addr;
    use xila::{
        network::{GET_IP_ADDRESS_COUNT, STORES_CONFIGURATION},
        users::UserIdentifier,
    };

    fn address(text: &str) -> Ipv4Addr {
        text.parse().unwrap()
    }

    #[task::test]
    async fn applies_to_the_stack_and_returns_to_dhcp() {
        let context = testing::initialize(false, true).await.context;
        let task = context.task_manager.get_current_task_identifier().await;
        context
            .task_manager
            .set_user(task, UserIdentifier::ROOT)
            .unwrap();
        let (packets, controller) = xila::network::create_loopback_device();
        context
            .network_manager
            .unwrap()
            .mount_interface(task, "test0", packets, controller, None)
            .await
            .unwrap();
        let mut file = open_interface(
            context.virtual_file_system,
            "test0",
            AccessFlags::READ_WRITE,
        )
        .await
        .unwrap();
        // Core stores nothing for a loopback link.
        assert!(!Present::read(context, &mut file).await.unwrap().can_save);

        let request = check("192.168.1.10/24", "192.168.1.1", "192.168.1.2").unwrap();
        apply(&mut file, request).await.unwrap();
        let expected = Configuration {
            dhcp: false,
            address: Some((address("192.168.1.10"), 24)),
            gateway: Some(address("192.168.1.1")),
            name_server: Some(address("192.168.1.2")),
        };
        assert_eq!(read(&mut file).await, Ok(expected));
        // A second apply replaces the values. It does not add to them.
        let request = check("10.0.0.2/8", "", "").unwrap();
        apply(&mut file, request).await.unwrap();
        assert_eq!(
            read(&mut file).await,
            Ok(Configuration {
                address: Some((address("10.0.0.2"), 8)),
                ..Default::default()
            })
        );
        assert_eq!(file.control(GET_IP_ADDRESS_COUNT, &()).await, Ok(1));

        apply(&mut file, Request::Dhcp).await.unwrap();
        assert_eq!(
            read(&mut file).await,
            Ok(Configuration {
                dhcp: true,
                ..Default::default()
            })
        );
        file.close(context.virtual_file_system).await.unwrap();
    }

    /// Run it with `xila/network_persistent_configuration`.
    #[task::test]
    async fn saves_the_values_for_the_next_start() {
        use drivers_core::wifi::{MockWifiConfiguration, MockWifiController};

        let context = testing::initialize(true, true).await.context;
        let (tasks, files) = (context.task_manager, context.virtual_file_system);
        let task = tasks.get_current_task_identifier().await;
        tasks.set_user(task, UserIdentifier::ROOT).unwrap();
        let (controller, _runner) = MockWifiController::new(MockWifiConfiguration::demo()).unwrap();
        let (packets, _) = xila::network::create_loopback_device();
        let network_manager = context.network_manager.unwrap();
        network_manager
            .mount_interface(task, "wlan0", packets, controller, None)
            .await
            .unwrap();
        let mut file = open_interface(files, "wlan0", AccessFlags::READ_WRITE)
            .await
            .unwrap();
        let present = Present::read(context, &mut file).await.unwrap();
        assert_eq!(present.can_save, STORES_CONFIGURATION);
        if !STORES_CONFIGURATION {
            return;
        }

        let graphics_manager = xila::graphics::ffi_manager();
        let mut panel = {
            let _guard = graphics_manager.lock().await;
            // SAFETY: the guard holds the lock.
            let page = unsafe { lvgl::lv_obj_create(lvgl::lv_screen_active()) };
            AddressPanel::new(page, &present).unwrap()
        };
        let stored = async || {
            let path = "/configuration/system/network-wlan0.json";
            let mut text = alloc::vec::Vec::new();
            File::read_from_path(files, task, path, &mut text)
                .await
                .unwrap();
            String::from_utf8(text).unwrap()
        };
        let expect_status = async |panel: &AddressPanel, expected: &CStr| {
            let _guard = graphics_manager.lock().await;
            // SAFETY: the guard holds the lock, and the label is live.
            let status = unsafe { CStr::from_ptr(lvgl::lv_label_get_text(panel.status)) };
            assert_eq!(status, expected);
        };

        let request = check("192.168.1.10/24", "192.168.1.1", "").unwrap();
        panel
            .apply_request(request, context, "wlan0", graphics_manager)
            .await;
        expect_status(&panel, t!(c"network.address.saved")).await;
        assert!(stored().await.contains("192.168.1.10"));

        panel
            .apply_request(Request::Dhcp, context, "wlan0", graphics_manager)
            .await;
        expect_status(&panel, c"").await;
        assert!(!stored().await.contains("192.168.1.10"));

        // The values are active when only the save fails. This directory is in
        // the place of the temporary file of Core.
        let temporary = "/configuration/system/network-wlan0.json.new";
        files.create_directory(task, &temporary).await.unwrap();
        panel
            .apply_request(request, context, "wlan0", graphics_manager)
            .await;
        expect_status(&panel, t!(c"network.address.save_failed")).await;
        assert!(!read(&mut file).await.unwrap().dhcp);
        file.close(files).await.unwrap();
    }
}
