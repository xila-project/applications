mod interface;
#[cfg(feature = "static-address")]
mod static_address;

use crate::{Error, Result};
use alloc::{
    boxed::Box,
    ffi::CString,
    string::{String, ToString},
    vec::Vec,
};
use core::{ffi::CStr, ptr::null_mut, time::Duration};
use interface::*;
use xila::{
    file_system::{AccessFlags, Path},
    graphics::{self, Event, EventKind, lvgl, symbol},
    internationalization::t,
    io_error::Kind,
    log,
    network::{self, InterfaceKind},
    virtual_file_system::{Directory, File, VirtualFileSystem},
};
use xila_network_control::read_when_free;

pub struct NetworkTab {
    context: &'static xila::executable::ExecutableContext,
    tab_container: *mut lvgl::lv_obj_t,
    interfaces_list: *mut lvgl::lv_obj_t,
    last_update: Option<Duration>,
    configuration_panel: Option<InterfacePanel>,
    /// The interface whose panel an event asked for.
    requested_panel: Option<String>,
    parent_tabview: *mut lvgl::lv_obj_t,
}

impl NetworkTab {
    pub const UPDATE_INTERVAL: Duration = Duration::from_secs(30);

    pub fn new(context: &'static xila::executable::ExecutableContext) -> Self {
        Self {
            context,
            tab_container: null_mut(),
            interfaces_list: null_mut(),
            last_update: None,
            configuration_panel: None,
            requested_panel: None,
            parent_tabview: null_mut(),
        }
    }

    pub async fn get_interface_kind_status(
        &self,
        interface_name: &str,
    ) -> Result<Option<(InterfaceKind, bool)>> {
        let virtual_file_system = &self.context.virtual_file_system;
        let mut file =
            open_interface(virtual_file_system, interface_name, AccessFlags::Read).await?;
        let mut status = None;
        let result = read_when_free(&mut || {
            status = read_kind_status(&mut file)?;
            Ok(())
        })
        .await;
        file.close(virtual_file_system).await?;
        result?;
        Ok(status)
    }

    /// The name, the kind and the link state of each interface.
    async fn read_interfaces(&self) -> Result<Vec<(String, InterfaceKind, bool)>> {
        let virtual_file_system = &self.context.virtual_file_system;

        let task_manager = &self.context.task_manager;

        let task = task_manager.get_current_task_identifier().await;

        let mut directory =
            Directory::open(virtual_file_system, task, Path::NETWORK_DEVICES).await?;

        let mut interfaces = Vec::new();
        while let Some(entry) = directory.read().await? {
            if entry.name == "." || entry.name == ".." {
                continue;
            }

            let (kind, is_up) = match self.get_interface_kind_status(&entry.name).await {
                Ok(Some(status)) => status,
                // A protocol client, or a node with a mode for other users.
                Ok(None) | Err(Error::VirtualFileSystem(Kind::PermissionDenied)) => continue,
                Err(error) => return Err(error),
            };

            log::information!(
                "Interface {} is {:?}, link is {}",
                entry.name,
                kind,
                if is_up { "up" } else { "down" }
            );
            interfaces.push((String::from(entry.name.as_str()), kind, is_up));
        }

        Ok(interfaces)
    }

    /// Replace the content of the list. The caller holds the graphics lock.
    fn show_interfaces(&mut self, interfaces: &[(String, InterfaceKind, bool)]) -> Result<()> {
        // Clear existing list items
        unsafe {
            lvgl::lv_obj_clean(self.interfaces_list);
        }

        for (name, kind, is_up) in interfaces {
            let label_text =
                CString::new(name.as_str()).map_err(|_| Error::FailedToCreateUiElement)?;

            let symbol = match kind {
                InterfaceKind::Ethernet => symbol::NETWORK_WIRED,
                InterfaceKind::WiFi => symbol::WIFI,
                InterfaceKind::Unknown => c"?",
            };

            unsafe {
                let button = lvgl::lv_list_add_button(
                    self.interfaces_list,
                    symbol.as_ptr() as _,
                    label_text.as_ptr() as *const _,
                );

                // Theme list-button style owns padding and gap; center content
                lvgl::lv_obj_set_flex_align(
                    button,
                    lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
                    lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
                    lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
                );

                let switch = lvgl::lv_switch_create(button);

                lvgl::lv_obj_set_state(switch, lvgl::LV_STATE_CHECKED as _, *is_up);
            }
        }

        // An empty list would look like a rendering fault.
        unsafe {
            if lvgl::lv_obj_get_child_count(self.interfaces_list) == 0 {
                lvgl::lv_list_add_text(
                    self.interfaces_list,
                    t!(c"network.status.no_interfaces").as_ptr(),
                );
            }
        }

        Ok(())
    }

    /// Build the tab. The caller holds the graphics lock. The first
    /// [`Self::refresh`] fills the list.
    pub fn create_ui(
        &mut self,
        parent_tabview: *mut lvgl::lv_obj_t,
    ) -> crate::error::Result<*mut lvgl::lv_obj_t> {
        self.parent_tabview = parent_tabview;

        self.tab_container =
            unsafe { lvgl::lv_tabview_add_tab(parent_tabview, t!(c"tabs.network").as_ptr()) };

        if self.tab_container.is_null() {
            return Err(crate::error::Error::FailedToCreateUiElement);
        }

        // Flex column layout so children can use flex_grow to fill the tile
        unsafe {
            super::setup_page(self.tab_container);
        }

        // Create interface list

        unsafe {
            self.interfaces_list = lvgl::lv_list_create(self.tab_container);
            if self.interfaces_list.is_null() {
                return Err(Error::FailedToCreateObject);
            }

            // File list properties - use flex grow to fill remaining space
            lvgl::lv_obj_set_width(self.interfaces_list, lvgl::lv_pct(100));
            lvgl::lv_obj_set_flex_grow(self.interfaces_list, 1); // Take remaining vertical space
        }

        Ok(self.tab_container)
    }

    pub fn close_panel(&mut self) {
        self.configuration_panel.take();
    }

    pub fn needs_refresh(&self) -> bool {
        self.configuration_panel
            .as_ref()
            .is_some_and(InterfacePanel::needs_refresh)
    }

    /// Update the panel or the list. The caller must not hold the graphics
    /// lock.
    pub async fn refresh(&mut self, graphics_manager: &'static graphics::Manager) {
        if let Some(panel) = &mut self.configuration_panel {
            let _guard = graphics_manager.lock().await;
            panel.refresh();
        } else {
            let now = self.context.time_manager.monotonic_now();
            if self
                .last_update
                .is_some_and(|last| now - last < Self::UPDATE_INTERVAL)
            {
                return;
            }
            // The state of the read is large, and the read is rare.
            let result = match Box::pin(self.read_interfaces()).await {
                Ok(interfaces) => {
                    let _guard = graphics_manager.lock().await;
                    self.show_interfaces(&interfaces)
                }
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                log::error!("Failed to update network interfaces: {:?}", error);
            }
            self.last_update = Some(now);
        }
    }

    /// Handle an event. The caller holds the graphics lock.
    pub fn handle_event(&mut self, event: &Event) -> bool {
        if let Some(panel) = &mut self.configuration_panel {
            if !panel.handle_event(event) {
                self.configuration_panel.take();
            }

            return true;
        }

        if event.code != EventKind::Clicked {
            return false;
        }

        // The graphics lock keeps these list children live while we match
        // the queued address and copy the interface name.
        let interface = unsafe {
            let count = lvgl::lv_obj_get_child_count(self.interfaces_list);
            let button = (0..count)
                .map(|index| lvgl::lv_obj_get_child(self.interfaces_list, index as i32))
                .find(|&child| {
                    event.is_target(child)
                        && lvgl::lv_obj_check_type(child, &lvgl::lv_list_button_class)
                });
            let Some(button) = button else {
                return false;
            };
            let label = lvgl::lv_obj_get_child(button, 1);
            if label.is_null() || !lvgl::lv_obj_check_type(label, &lvgl::lv_label_class) {
                return false;
            }
            let text = lvgl::lv_label_get_text(label);
            if text.is_null() {
                return false;
            }
            let Ok(interface) = CStr::from_ptr(text).to_str() else {
                return false;
            };
            interface.to_string()
        };

        self.requested_panel = Some(interface);
        true
    }

    /// Open the panel that an event asked for. The caller must not hold the
    /// graphics lock.
    pub async fn run_pending(&mut self, graphics_manager: &'static graphics::Manager) {
        #[cfg(feature = "static-address")]
        if let Some(panel) = &mut self.configuration_panel
            && let Some(address) = &mut panel.address
            && let Some(request) = address.request.take()
        {
            // The state of the work is large, and the work is rare.
            Box::pin(address.apply_request(
                request,
                self.context,
                &panel.interface,
                graphics_manager,
            ))
            .await;
        }
        let Some(interface) = self.requested_panel.take() else {
            return;
        };
        log::information!("Opening configuration panel for interface: {}", interface);
        match Box::pin(InterfacePanel::new(
            self.context,
            interface,
            // Over the tab bar: a small display has no height for two bars.
            self.parent_tabview,
            graphics_manager,
        ))
        .await
        {
            Ok(panel) => {
                self.configuration_panel.replace(panel);
            }
            Err(e) => {
                log::error!("Failed to create configuration panel: {:?}", e);
            }
        }
    }
}

/// The kind and the link state of one interface, or `None` for a protocol
/// client, which shares the directory of the interfaces.
fn read_kind_status(file: &mut File<'_>) -> xila::io_error::Result<Option<(InterfaceKind, bool)>> {
    let file = file.as_synchronous_file_mut();
    let kind = match file.control(network::GET_KIND, &()) {
        Ok(kind) => kind,
        Err(Kind::Unsupported) => return Ok(None),
        Err(error) => return Err(error),
    };
    // Unknown payload bytes are invalid, as in the shell commands.
    let kind = InterfaceKind::try_from(kind).map_err(|_| Kind::InvalidArgument)?;
    let up = file.control(network::IS_LINK_UP, &())?;
    let up = bool::try_from(up).map_err(|_| Kind::InvalidArgument)?;
    Ok(Some((kind, up)))
}

pub async fn open_interface<'a>(
    virtual_file_system: &'a VirtualFileSystem,
    interface: &str,
    access: AccessFlags,
) -> Result<File<'a>> {
    let task_manager = virtual_file_system.task_manager();

    let task = task_manager.get_current_task_identifier().await;

    let path = Path::NETWORK_DEVICES
        .join(Path::from_str(interface))
        .ok_or(Error::FailedToCreateUiElement)?;

    Ok(File::open(virtual_file_system, task, &path, access.into()).await?)
}

/// Open an interface to change it, or only to read it when the mode of its node
/// does not let the user write. [`can_change`] tells which one.
async fn open_interface_for_panel<'a>(
    virtual_file_system: &'a VirtualFileSystem,
    interface: &str,
) -> Result<File<'a>> {
    match open_interface(virtual_file_system, interface, AccessFlags::READ_WRITE).await {
        Err(Error::VirtualFileSystem(Kind::PermissionDenied)) => {
            open_interface(virtual_file_system, interface, AccessFlags::Read).await
        }
        result => result,
    }
}

/// Core refuses the commands that change an interface on a file without write
/// access. The panels then show the state only.
fn can_change(file: &File<'_>) -> bool {
    file.get_access()
        .is_ok_and(|access| access.contains(AccessFlags::Write))
}

pub(crate) mod wifi;

#[cfg(all(test, target_os = "linux"))]
pub(crate) mod tests {
    use xila::{
        file_system::Permissions,
        users::{GroupIdentifier, UserIdentifier, names::SUDO_GROUP_IDENTIFIER},
    };

    /// Register an account that is only in its own group. An open needs the
    /// primary group of the user, thus an identifier alone is not sufficient.
    pub(crate) fn add_guest(context: &xila::executable::ExecutableContext) -> UserIdentifier {
        let (user, group) = (UserIdentifier::new(1001), GroupIdentifier::new(1001));
        let users = context.users_manager;
        users.add_group(group, "guest", &[user]).unwrap();
        users.add_user(user, "guest", group, "/").unwrap();
        user
    }

    /// Let each user read the node, and only root and the `sudo` group change
    /// it. The task runs as root.
    pub(crate) async fn restrict_changes(
        context: &xila::executable::ExecutableContext,
        path: &str,
    ) {
        let files = context.virtual_file_system;
        let task = context.task_manager.get_current_task_identifier().await;
        files
            .set_ownership(task, path, None, Some(SUDO_GROUP_IDENTIFIER))
            .await
            .unwrap();
        files
            .set_permissions(task, path, Permissions::from_octal(0o664).unwrap())
            .await
            .unwrap();
    }
}
