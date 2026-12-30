#[cfg(feature = "static-address")]
use super::static_address::{AddressPanel, Present};
use super::wifi::{WifiPanel, label, station_capabilities};
use crate::{
    Error, Result,
    tabs::network::{can_change, open_interface_for_panel},
};
use alloc::{boxed::Box, format, string::String, vec::Vec};
use core::ptr::null_mut;
use device::wifi::WifiCapabilities;
use xila::{
    graphics::{self, EventKind, lvgl},
    internationalization::t,
    log,
    network::{
        GET_DNS_SERVER, GET_DNS_SERVER_COUNT, GET_HARDWARE_ADDRESS, GET_IP_ADDRESS,
        GET_IP_ADDRESS_COUNT, GET_ROUTE, GET_ROUTE_COUNT,
    },
    virtual_file_system::File,
};
use xila_network_control::read_when_free;

/// The height that the tab bar and the page keep in a low window, for example
/// above the on-screen keyboard, in density-independent pixels. The panel then
/// scrolls. A lower value can hide a part of a field. Above 120, the panel does
/// not fit under the status bar of the shell on a display of 320 by 240, when the
/// fonts have capital letters with accents and so higher lines.
const SHORTEST_TABVIEW: i32 = 118;

/// The values under each heading of the General tab, each one NUL-terminated.
type GeneralValues = [Vec<String>; 4];

// Construction can fail after creating child widgets (for example on OOM).
// Delete the partial tree while the caller still owns the graphics lock.
struct PanelConstructionGuard(*mut lvgl::lv_obj_t);
impl Drop for PanelConstructionGuard {
    fn drop(&mut self) {
        unsafe {
            lvgl::lv_obj_delete(self.0);
        }
    }
}

pub struct InterfacePanel {
    #[cfg(feature = "static-address")]
    pub(super) address: Option<Box<AddressPanel>>,
    main_container: *mut lvgl::lv_obj_t,

    cancel_button: *mut lvgl::lv_obj_t,
    pub(super) interface: String,
    wifi: Option<Box<WifiPanel>>,
}

impl InterfacePanel {
    /// Show the values of [`Self::read_general_values`]. The caller holds the
    /// graphics lock.
    fn create_general_list(parent: *mut lvgl::lv_obj_t, values: &GeneralValues) {
        let headings = [
            t!(c"network.fields.mac_address"),
            t!(c"network.fields.address"),
            t!(c"network.fields.routes"),
            t!(c"network.fields.dns_servers"),
        ];
        unsafe {
            let list = lvgl::lv_list_create(parent);
            lvgl::lv_obj_set_size(list, lvgl::lv_pct(100), lvgl::lv_pct(100));
            // Below the button bar, take the height that the bar leaves.
            lvgl::lv_obj_set_flex_grow(list, 1);

            for (heading, values) in headings.into_iter().zip(values) {
                lvgl::lv_list_add_text(list, heading.as_ptr());
                for value in values {
                    lvgl::lv_list_add_button(list, null_mut(), value.as_ptr() as _);
                }
            }
        }
    }

    /// Read the values of the General tab with one probe for each command.
    fn read_general_values(
        file: &mut File<'_>,
    ) -> core::result::Result<GeneralValues, xila::io_error::Kind> {
        let file = file.as_synchronous_file_mut();
        let mut values = GeneralValues::default();
        let [hardware_addresses, addresses, routes, servers] = &mut values;

        match file.control(GET_HARDWARE_ADDRESS, &()) {
            Ok([a, b, c, d, e, f]) => hardware_addresses
                .push(format!("{a:02X}:{b:02X}:{c:02X}:{d:02X}:{e:02X}:{f:02X}\0")),
            // An interface without Ethernet frames, such as a TUN device.
            Err(xila::io_error::Kind::Unsupported) => {}
            Err(error) => return Err(error),
        }

        for index in 0..file.control(GET_IP_ADDRESS_COUNT, &())? {
            let address = file.control(GET_IP_ADDRESS, &index)?;
            let address = xila::network::IpCidr::try_from(address)?;
            addresses.push(format!("{address}\0"));
        }

        for index in 0..file.control(GET_ROUTE_COUNT, &())? {
            let route = file.control(GET_ROUTE, &index)?;
            let route = xila::network::Route::try_from(route)?;
            routes.push(format!("{} via {}\0", route.cidr, route.via_router));
        }

        for index in 0..file.control(GET_DNS_SERVER_COUNT, &())? {
            let server = file.control(GET_DNS_SERVER, &index)?;
            let server = core::net::IpAddr::try_from(server)?;
            servers.push(format!("{server}\0"));
        }

        Ok(values)
    }

    /// Read the interface, then build the panel under the graphics lock. The
    /// caller must not hold the lock.
    pub async fn new(
        context: &'static xila::executable::ExecutableContext,
        interface: String,
        parent_tabview: *mut lvgl::lv_obj_t,
        graphics_manager: &'static graphics::Manager,
    ) -> Result<Self> {
        let virtual_file_system = context.virtual_file_system;
        let mut file = open_interface_for_panel(virtual_file_system, &interface).await?;
        let mut values = GeneralValues::default();
        read_when_free(&mut || {
            values = Self::read_general_values(&mut file)?;
            Ok(())
        })
        .await?;
        let station = station_capabilities(&mut file).await?;
        #[cfg(feature = "static-address")]
        // An interface without a hardware address cannot return to DHCP.
        let present = if values[0].is_empty() {
            None
        } else {
            Some(Present::read(context, &mut file).await?)
        };

        let (panel, unused) = {
            let _guard = graphics_manager.lock().await;
            Self::build(
                interface,
                parent_tabview,
                file,
                &values,
                station,
                #[cfg(feature = "static-address")]
                present.as_ref(),
            )?
        };
        // `File::close` does not suspend, so a cancellation cannot drop the
        // panel here, without the lock.
        if let Some(file) = unused
            && let Err(error) = file.close(virtual_file_system).await
        {
            log::warning!("Failed to close the network interface: {:?}", error);
        }
        Ok(panel)
    }

    /// Build the widgets. The caller holds the graphics lock and
    /// `parent_tabview` is live. The returned file is the one that the panel
    /// does not use.
    fn build(
        interface: String,
        parent_tabview: *mut lvgl::lv_obj_t,
        file: File<'static>,
        values: &GeneralValues,
        station: Option<WifiCapabilities>,
        #[cfg(feature = "static-address")] present: Option<&Present>,
    ) -> Result<(Self, Option<File<'static>>)> {
        // Create a container for the entire configuration panel
        let main_container = unsafe { lvgl::lv_obj_create(parent_tabview) };
        if main_container.is_null() {
            return Err(Error::FailedToCreateObject);
        }

        unsafe {
            lvgl::lv_obj_add_flag(main_container, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_FLOATING);
            lvgl::lv_obj_set_size(main_container, lvgl::lv_pct(100), lvgl::lv_pct(100));
            lvgl::lv_obj_set_flex_flow(main_container, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_COLUMN);
            lvgl::lv_obj_set_style_pad_all(main_container, 0, lvgl::LV_STATE_DEFAULT);
            lvgl::lv_obj_set_style_border_width(main_container, 0, lvgl::LV_STATE_DEFAULT);
            lvgl::lv_obj_set_style_radius(main_container, 0, lvgl::LV_STATE_DEFAULT);
        }

        let construction_guard = PanelConstructionGuard(main_container);

        // Create button container
        let button_container = unsafe { lvgl::lv_obj_create(main_container) };
        if button_container.is_null() {
            return Err(Error::FailedToCreateObject);
        }

        unsafe {
            lvgl::lv_obj_set_size(button_container, lvgl::lv_pct(100), lvgl::LV_SIZE_CONTENT);
            lvgl::lv_obj_set_flex_flow(button_container, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_ROW);
            lvgl::lv_obj_set_flex_align(
                button_container,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_SPACE_BETWEEN,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
            );
            lvgl::lv_obj_set_style_border_side(
                button_container,
                lvgl::lv_border_side_t_LV_BORDER_SIDE_BOTTOM,
                lvgl::LV_PART_MAIN,
            );
        }

        let cancel_button = unsafe {
            // Cancel button
            let cancel_button = lvgl::lv_button_create(button_container);
            let cancel_label = lvgl::lv_label_create(cancel_button);
            let cancel_text = t!(c"actions.cancel");
            lvgl::lv_label_set_text(cancel_label, cancel_text.as_ptr() as *const _);

            cancel_button
        };

        // The title is the name of the interface, which needs no translation.
        // A file name has no NUL byte.
        let mut title = interface.clone();
        title.push('\0');
        unsafe {
            let title_label = lvgl::lv_label_create(button_container);
            // LVGL copies this text.
            lvgl::lv_label_set_text(title_label, title.as_ptr().cast());
        }

        // Each page has a tab. An interface with one page needs no tab bar.
        let mut unused = None;
        let read_only = !can_change(&file);
        let tabbed = station.is_some();
        #[cfg(feature = "static-address")]
        let tabbed = tabbed || present.is_some();
        let (general, tabview) = if tabbed {
            let tabview = unsafe { lvgl::lv_tabview_create(main_container) };
            if tabview.is_null() {
                return Err(Error::FailedToCreateObject);
            }
            unsafe {
                lvgl::lv_obj_set_width(tabview, lvgl::lv_pct(100));
                lvgl::lv_obj_set_flex_grow(tabview, 1);
                lvgl::lv_obj_set_style_min_height(
                    tabview,
                    graphics::page::pixels(SHORTEST_TABVIEW),
                    lvgl::LV_STATE_DEFAULT,
                );
                crate::tabs::disable_tab_swipe(tabview);
            }
            (Self::add_page(tabview, t!(c"tabs.general"))?, tabview)
        } else {
            (main_container, null_mut())
        };
        Self::create_general_list(general, values);
        let wifi = match station {
            Some(capabilities) => {
                let page = Self::add_page(tabview, t!(c"wifi.title"))?;
                Self::add_note(page, read_only)?;
                let panel = Box::new(WifiPanel::new(page, file, capabilities)?);
                unsafe { lvgl::lv_tabview_set_active(tabview, 1, false) };
                Some(panel)
            }
            None => {
                unused = Some(file);
                None
            }
        };
        #[cfg(feature = "static-address")]
        let address = present
            .map(|present| {
                let page = Self::add_page(tabview, c"IPv4")?;
                Self::add_note(page, read_only)?;
                AddressPanel::new(page, present)
            })
            .transpose()?
            .map(Box::new);

        let interface = Self {
            #[cfg(feature = "static-address")]
            address,
            main_container,
            cancel_button,
            interface,
            wifi,
        };

        core::mem::forget(construction_guard);
        Ok((interface, unused))
    }

    fn add_page(
        tabview: *mut lvgl::lv_obj_t,
        name: &core::ffi::CStr,
    ) -> Result<*mut lvgl::lv_obj_t> {
        // SAFETY: the caller holds the graphics lock and `tabview` is live.
        let page = unsafe { lvgl::lv_tabview_add_tab(tabview, name.as_ptr()) };
        if page.is_null() {
            return Err(Error::FailedToCreateObject);
        }
        // The padding of the theme is larger. In a low window, it hides a part
        // of a result with three lines.
        // SAFETY: as above, and `page` is live.
        unsafe { crate::tabs::setup_page(page) };
        Ok(page)
    }

    /// Tell the user why the controls of `page` are disabled. The caller holds
    /// the graphics lock and `page` is live.
    fn add_note(page: *mut lvgl::lv_obj_t, read_only: bool) -> Result<()> {
        if read_only {
            // SAFETY: the caller holds the graphics lock and `page` is live.
            unsafe { label(page, t!(c"network.status.read_only"))? };
        }
        Ok(())
    }

    pub fn needs_refresh(&self) -> bool {
        self.wifi.is_some()
    }

    pub fn refresh(&mut self) {
        if let Some(wifi) = &mut self.wifi {
            wifi.refresh();
        }
    }

    /// Handle an event. The caller holds the graphics lock. Return false when
    /// the panel must close.
    pub fn handle_event(&mut self, event: &graphics::Event) -> bool {
        if let Some(wifi) = &mut self.wifi {
            wifi.handle_event(event);
        }
        #[cfg(feature = "static-address")]
        if let Some(address) = &mut self.address {
            address.handle_event(event);
        }

        if event.code == EventKind::Clicked && event.is_target(self.cancel_button) {
            log::information!("Cancel button clicked in interface panel");
            return false;
        }

        true
    }
}

impl Drop for InterfacePanel {
    fn drop(&mut self) {
        self.wifi.take(); // clear the password before deleting its widgets
        unsafe {
            lvgl::lv_obj_delete(self.main_container);
            log::information!("Interface panel for {} has been deleted", self.interface);
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::tabs::network::{NetworkTab, open_interface};
    use core::net::{IpAddr, Ipv4Addr};
    use xila::{file_system::AccessFlags, network::InterfaceKind, task, users::UserIdentifier};

    /// An interface whose network stack is busy for the first probe of each set of
    /// reads, as when the interface runner holds it. The set then answers.
    #[expect(clippy::disallowed_types, reason = "host-only unit test")]
    struct BusyInterface {
        probed: core::sync::atomic::AtomicBool,
        hardware_address: xila::io_error::Result<[u8; 6]>,
    }

    impl Default for BusyInterface {
        fn default() -> Self {
            Self {
                probed: Default::default(),
                hardware_address: Ok([2, 0, 0, 0, 0, 1]),
            }
        }
    }

    impl xila::file_system::MountOperations for BusyInterface {}
    impl xila::file_system::DirectCharacterDevice for BusyInterface {}
    impl xila::file_system::DirectBaseOperations for BusyInterface {
        fn read(
            &self,
            _: &mut core::task::Context<'_>,
            _: &mut [u8],
            _: xila::file_system::Size,
        ) -> core::task::Poll<xila::io_error::Result<usize>> {
            core::task::Poll::Ready(Err(xila::io_error::Kind::Unsupported))
        }

        fn write(
            &self,
            _: &mut core::task::Context<'_>,
            _: &[u8],
            _: xila::file_system::Size,
        ) -> core::task::Poll<xila::io_error::Result<usize>> {
            core::task::Poll::Ready(Err(xila::io_error::Kind::Unsupported))
        }

        fn control(
            &self,
            context: &mut core::task::Context<'_>,
            command: xila::file_system::ControlCommandIdentifier,
            _: &xila::shared::AnyByLayout,
            output: &mut xila::shared::AnyByLayout,
        ) -> core::task::Poll<xila::io_error::Result<()>> {
            use xila::file_system::ControlCommand;
            use xila::network::*;

            if (command == GET_KIND::IDENTIFIER || command == GET_HARDWARE_ADDRESS::IDENTIFIER)
                && !self
                    .probed
                    .fetch_xor(true, core::sync::atomic::Ordering::Relaxed)
            {
                context.waker().wake_by_ref();
                return core::task::Poll::Pending;
            }
            core::task::Poll::Ready(match command {
                #[cfg(feature = "static-address")]
                GET_DHCP_STATE::IDENTIFIER => {
                    GET_DHCP_STATE::cast_output(output).map(|state| *state = 0)
                }
                GET_KIND::IDENTIFIER => {
                    GET_KIND::cast_output(output).map(|kind| *kind = InterfaceKind::Ethernet as u8)
                }
                IS_LINK_UP::IDENTIFIER => IS_LINK_UP::cast_output(output).map(|up| *up = 1),
                GET_STATE::IDENTIFIER => GET_STATE::cast_output(output).map(|state| *state = 1),
                GET_HARDWARE_ADDRESS::IDENTIFIER => self.hardware_address.and_then(|value| {
                    GET_HARDWARE_ADDRESS::cast_output(output).map(|address| *address = value)
                }),
                GET_MAXIMUM_TRANSMISSION_UNIT::IDENTIFIER => {
                    GET_MAXIMUM_TRANSMISSION_UNIT::cast_output(output).map(|size| *size = 1500)
                }
                GET_IP_ADDRESS_COUNT::IDENTIFIER => {
                    GET_IP_ADDRESS_COUNT::cast_output(output).map(|count| *count = 1)
                }
                GET_IP_ADDRESS::IDENTIFIER => GET_IP_ADDRESS::cast_output(output).map(|address| {
                    *address = IpCidr::new(Ipv4Addr::new(192, 168, 1, 10).into(), 24).into()
                }),
                GET_ROUTE_COUNT::IDENTIFIER => {
                    GET_ROUTE_COUNT::cast_output(output).map(|count| *count = 1)
                }
                GET_ROUTE::IDENTIFIER => GET_ROUTE::cast_output(output)
                    .map(|route| *route = Route::new_default_ipv4([192, 168, 1, 1]).into()),
                GET_DNS_SERVER_COUNT::IDENTIFIER => {
                    GET_DNS_SERVER_COUNT::cast_output(output).map(|count| *count = 1)
                }
                GET_DNS_SERVER::IDENTIFIER => GET_DNS_SERVER::cast_output(output)
                    .map(|server| *server = IpAddr::from([8, 8, 8, 8]).into()),
                _ => Err(xila::io_error::Kind::Unsupported),
            })
        }
    }

    async fn mount_without_hardware_address(
        context: &xila::executable::ExecutableContext,
        name: &str,
        error: xila::io_error::Kind,
    ) {
        let interface = BusyInterface {
            hardware_address: Err(error),
            ..Default::default()
        };
        let task = context.task_manager.get_current_task_identifier().await;
        context
            .virtual_file_system
            .mount_character_device(task, format!("/devices/network/{name}").as_str(), interface)
            .await
            .unwrap();
    }

    #[task::test]
    async fn an_interface_can_have_no_hardware_address() {
        use xila::io_error::Kind;

        let context = testing::initialize(true, false).await.context;
        let mut results = Vec::new();
        for (name, error) in [("tun0", Kind::Unsupported), ("fault0", Kind::InputOutput)] {
            mount_without_hardware_address(context, name, error).await;
            let mut file =
                open_interface(context.virtual_file_system, name, AccessFlags::READ_WRITE)
                    .await
                    .unwrap();
            let mut values = GeneralValues::default();
            let result = read_when_free(&mut || {
                values = InterfacePanel::read_general_values(&mut file)?;
                Ok(())
            })
            .await;
            results.push(result.map(|()| values));
            file.close(context.virtual_file_system).await.unwrap();
        }
        let [tunnel, fault] = results.try_into().unwrap();
        let [hardware_addresses, addresses, ..] = tunnel.unwrap();
        assert!(hardware_addresses.is_empty());
        assert_eq!(addresses, ["192.168.1.10/24\0"]);
        // Each other error stays an error.
        assert_eq!(fault.unwrap_err(), Kind::InputOutput);
    }

    /// Check that no parent hides a part of `object`. The caller holds the
    /// graphics lock.
    unsafe fn assert_visible(object: *mut lvgl::lv_obj_t) {
        unsafe {
            let [mut inner, mut outer] = [lvgl::lv_area_t::default(); 2];
            lvgl::lv_obj_get_coords(object, &mut inner);
            let mut parent = lvgl::lv_obj_get_parent(object);
            while !parent.is_null() {
                lvgl::lv_obj_get_coords(parent, &mut outer);
                assert!(
                    inner.x1 >= outer.x1
                        && inner.x2 <= outer.x2
                        && inner.y1 >= outer.y1
                        && inner.y2 <= outer.y2,
                    "{inner:?} in {outer:?}"
                );
                parent = lvgl::lv_obj_get_parent(parent);
            }
        }
    }

    /// Mount the simulated Wi-Fi interface `wlan0`. The task runs as root.
    async fn mount_wifi(context: &'static xila::executable::ExecutableContext) {
        use core::time::Duration;
        use drivers_core::wifi::{MockWifiConfiguration, MockWifiController};

        let task = context.task_manager.get_current_task_identifier().await;
        let network_manager = Box::leak(Box::new(xila::network::initialize(
            context.task_manager,
            context.virtual_file_system,
            context.time_manager,
            &testing_support::RandomDevice,
        )));
        let mut fixture = MockWifiConfiguration::demo();
        fixture.scan_latency = Duration::from_millis(10);
        let (controller, runner) = MockWifiController::new(fixture).unwrap();
        let (packets, _) = xila::network::create_loopback_device();
        network_manager
            .mount_interface(task, "wlan0", packets, controller, None)
            .await
            .unwrap();
        context
            .task_manager
            .spawn(task, "Wi-Fi panel test", None, move |_| async move {
                runner.run().await
            })
            .await
            .unwrap();
    }

    /// Each user sees the state. Only a member of the group of the node changes
    /// it.
    #[task::test]
    async fn the_mode_of_the_node_selects_who_changes_the_interface() {
        let context = testing::initialize(true, false).await.context;
        let tasks = context.task_manager;
        let task = tasks.get_current_task_identifier().await;
        tasks.set_user(task, UserIdentifier::ROOT).unwrap();
        mount_wifi(context).await;
        crate::tabs::network::tests::restrict_changes(context, "/devices/network/wlan0").await;
        // A protocol client that is only for its own group is not in the list.
        let client = "/devices/network/client";
        let files = context.virtual_file_system;
        files
            .mount_character_device(task, client, drivers_core::NullDevice)
            .await
            .unwrap();
        let owner_only = xila::file_system::Permissions::from_octal(0o600).unwrap();
        files
            .set_permissions(task, client, owner_only)
            .await
            .unwrap();
        let administrator = context
            .users_manager
            .get_user_identifier("administrator")
            .unwrap();
        let guest = crate::tabs::network::tests::add_guest(context);
        let graphics_manager = graphics::ffi_manager();

        for (user, can_change) in [(guest, false), (administrator, true)] {
            tasks.set_user(task, user).unwrap();
            let interfaces = NetworkTab::new(context).read_interfaces().await.unwrap();
            assert_eq!(interfaces.len(), 1);
            assert_eq!(interfaces[0].0, "wlan0");
            assert_eq!(interfaces[0].1, InterfaceKind::WiFi);

            let parent = {
                let _guard = graphics_manager.lock().await;
                // SAFETY: the guard holds the lock, and the screen is live.
                unsafe { lvgl::lv_obj_create(lvgl::lv_screen_active()) }
            };
            let mut panel =
                InterfacePanel::new(context, String::from("wlan0"), parent, graphics_manager)
                    .await
                    .unwrap();
            let _guard = graphics_manager.lock().await;
            panel.wifi.as_mut().unwrap().assert_can_change(can_change);
            #[cfg(feature = "static-address")]
            panel
                .address
                .as_ref()
                .unwrap()
                .assert_can_change(can_change);
            drop(panel);
            // SAFETY: the guard holds the lock, and the object is live.
            unsafe { lvgl::lv_obj_delete(parent) };
        }
    }

    #[task::test]
    async fn the_panel_fits_a_small_display_and_closes() {
        use core::mem::ManuallyDrop;
        use xila::graphics::Event;

        let context = testing::initialize(true, false).await.context;
        let task = context.task_manager.get_current_task_identifier().await;
        context
            .task_manager
            .set_user(task, UserIdentifier::ROOT)
            .unwrap();
        mount_wifi(context).await;
        context
            .virtual_file_system
            .mount_character_device(task, "/devices/network/busy0", BusyInterface::default())
            .await
            .unwrap();
        mount_without_hardware_address(context, "tun0", xila::io_error::Kind::Unsupported).await;
        let graphics_manager = graphics::ffi_manager();

        for (width, height, density) in [
            (240, 240, 165),
            (320, 240, 165),
            (480, 320, 165),
            (320, 240, 130),
        ] {
            for (name, has_tabs) in [("busy0", false), ("tun0", false), ("wlan0", true)] {
                let (mut window, network, available) = {
                    let mut lock = graphics_manager.lock().await;
                    // SAFETY: the guard holds the lock, and the display exists.
                    let available = unsafe {
                        let display = lvgl::lv_display_get_default();
                        // The theme reads the density when the resolution changes.
                        lvgl::lv_display_set_dpi(display, density);
                        lvgl::lv_display_set_resolution(display, width, height);
                        // The status bar of the graphical shell takes the rest.
                        let font = graphics::fonts::get_font_medium();
                        height - font.line_height - 2 * graphics::page::pixels(4)
                    };
                    let window = ManuallyDrop::new(
                        lock.with_lvgl(|lvgl| graphics_manager.create_window(lvgl))
                            .unwrap()
                            .unwrap(),
                    );
                    // SAFETY: the guard holds the lock, and the window is live.
                    let tabview = unsafe {
                        lvgl::lv_obj_set_style_pad_all(window.as_object(), 0, 0);
                        lvgl::lv_obj_set_height(window.as_object(), available);
                        lvgl::lv_tabview_create(window.as_object())
                    };
                    let mut network = NetworkTab::new(context);
                    network.create_ui(tabview).unwrap();
                    (window, network, available)
                };
                let mut panel = InterfacePanel::new(
                    context,
                    String::from(name),
                    network.parent_tabview,
                    graphics_manager,
                )
                .await
                .unwrap();

                let _guard = graphics_manager.lock().await;
                // SAFETY: the guard holds the lock, and the objects are live.
                unsafe {
                    lvgl::lv_obj_update_layout(window.as_object());
                    let area = |object| {
                        let mut area = lvgl::lv_area_t::default();
                        lvgl::lv_obj_get_coords(object, &mut area);
                        area
                    };
                    let outer = area(panel.main_container);
                    let close = area(panel.cancel_button);
                    let content = lvgl::lv_obj_get_child(panel.main_container, 1);
                    assert_eq!(lvgl::lv_obj_get_child_count(panel.main_container), 2);
                    assert_eq!(
                        lvgl::lv_obj_check_type(content, &lvgl::lv_tabview_class),
                        has_tabs || (name != "tun0" && cfg!(feature = "static-address"))
                    );
                    assert!(close.x1 >= 0 && close.x2 < width);
                    assert!(close.y1 >= outer.y1 && close.y2 < height);
                    let bar = lvgl::lv_obj_get_child(panel.main_container, 0);
                    let title = lvgl::lv_obj_get_child(bar, 1);
                    let text = core::ffi::CStr::from_ptr(lvgl::lv_label_get_text(title));
                    assert_eq!(text.to_str(), Ok(name));
                    let title = area(title);
                    assert!(title.x1 > close.x2 && title.x2 < width);
                    let content = area(content);
                    assert!(content.y1 > close.y2);
                    assert!(content.y2 <= outer.y2 && content.y2 < height);
                    assert!(content.y2 > content.y1);
                }
                #[cfg(feature = "static-address")]
                if let Some(address) = &mut panel.address {
                    address.assert_results_are_visible();
                }
                // SAFETY: the guard holds the lock, and the objects are live.
                unsafe {
                    let tabview = lvgl::lv_obj_get_child(panel.main_container, 1);
                    let mut fields = Vec::new();
                    fields.extend(panel.wifi.iter().map(|wifi| (1, wifi.password)));
                    #[cfg(feature = "static-address")]
                    if let Some(address) = &panel.address {
                        let tab = lvgl::lv_tabview_get_tab_count(tabview) - 1;
                        fields.extend(address.fields.map(|field| (tab, field)));
                    }
                    for (tab, field) in fields {
                        lvgl::lv_tabview_set_active(tabview, tab, false);
                        // The on-screen keyboard takes at most half of the
                        // display, and then scrolls to the field.
                        lvgl::lv_obj_set_height(window.as_object(), available - height / 2);
                        lvgl::lv_obj_update_layout(window.as_object());
                        lvgl::lv_obj_scroll_to_view_recursive(field, false);
                        assert_visible(field);
                        lvgl::lv_obj_set_height(window.as_object(), available);
                        lvgl::lv_obj_update_layout(window.as_object());
                        assert_visible(panel.cancel_button);
                    }
                }
                let click = Event::new(EventKind::Clicked, panel.cancel_button, None);
                assert!(!panel.handle_event(&click));
                drop(panel);
                // SAFETY: the guard holds the lock.
                unsafe { ManuallyDrop::drop(&mut window) };
            }
        }
    }

    #[task::test]
    async fn reads_a_busy_interface() {
        let context = testing::initialize(false, false).await.context;
        let task = context.task_manager.get_current_task_identifier().await;
        context
            .task_manager
            .set_user(task, UserIdentifier::ROOT)
            .unwrap();
        context
            .virtual_file_system
            .mount_character_device(task, "/devices/network/busy0", BusyInterface::default())
            .await
            .unwrap();

        let interfaces = NetworkTab::new(context).read_interfaces().await.unwrap();
        assert_eq!(
            interfaces,
            [(String::from("busy0"), InterfaceKind::Ethernet, true)]
        );

        let mut file = open_interface(
            context.virtual_file_system,
            "busy0",
            AccessFlags::READ_WRITE,
        )
        .await
        .unwrap();
        let mut values = GeneralValues::default();
        read_when_free(&mut || {
            values = InterfacePanel::read_general_values(&mut file)?;
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(
            values,
            [
                ["02:00:00:00:00:01\0"],
                ["192.168.1.10/24\0"],
                ["0.0.0.0/0 via 192.168.1.1\0"],
                ["8.8.8.8\0"],
            ]
            .map(|values| values.map(String::from).to_vec())
        );
        assert_eq!(station_capabilities(&mut file).await, Ok(None));

        // An HTTP client is in the same directory and is not an interface.
        context
            .virtual_file_system
            .mount_character_device(task, "/devices/network/client", drivers_core::NullDevice)
            .await
            .unwrap();
        let mut file = open_interface(
            context.virtual_file_system,
            "client",
            AccessFlags::READ_WRITE,
        )
        .await
        .unwrap();
        assert_eq!(station_capabilities(&mut file).await, Ok(None));
    }
}
