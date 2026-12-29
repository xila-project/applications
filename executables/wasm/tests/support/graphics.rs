use xila::{
    file_system::{
        ControlCommand, ControlCommandIdentifier, DirectBaseOperations, DirectCharacterDevice,
        MountOperations, Size,
    },
    graphics,
    shared::AnyByLayout,
};

struct HeadlessDevice;
impl MountOperations for HeadlessDevice {}
impl DirectCharacterDevice for HeadlessDevice {}
impl DirectBaseOperations for HeadlessDevice {
    fn read(
        &self,
        _cx: &mut core::task::Context<'_>,
        buffer: &mut [u8],
        _: Size,
    ) -> core::task::Poll<xila::io_error::Result<usize>> {
        xila::file_system::ready(|| {
            let mut input = graphics::input::InputData::default();
            buffer.copy_from_slice(input.as_mut());
            Ok(buffer.len())
        })
    }
    fn write(
        &self,
        _cx: &mut core::task::Context<'_>,
        buffer: &[u8],
        _: Size,
    ) -> core::task::Poll<xila::io_error::Result<usize>> {
        xila::file_system::ready(|| Ok(buffer.len()))
    }
    fn control(
        &self,
        _cx: &mut core::task::Context<'_>,
        command: ControlCommandIdentifier,
        _: &AnyByLayout,
        output: &mut AnyByLayout,
    ) -> core::task::Poll<xila::io_error::Result<()>> {
        xila::file_system::ready(|| {
            match command {
                device::screen::GET_RESOLUTION::IDENTIFIER => {
                    *device::screen::GET_RESOLUTION::cast_output(output)? =
                        device::screen::Point::new(320, 240);
                }
                device::screen::WAS_RESIZED::IDENTIFIER => {
                    *device::screen::WAS_RESIZED::cast_output(output)? = 0
                }
                device::screen::SET_DRAWING_AREA::IDENTIFIER => (),
                _ => return Err(xila::io_error::Kind::Unsupported),
            }
            Ok(())
        })
    }
}

/// The process-wide graphics manager. LVGL is a single global instance that
/// can be initialized once per process, so every test of a binary shares one
/// manager; `#[task::test]` already runs those tests one at a time.
pub async fn manager() -> &'static graphics::Manager {
    static MANAGER: std::sync::OnceLock<&'static graphics::Manager> = std::sync::OnceLock::new();
    if let Some(manager) = MANAGER.get() {
        return manager;
    }
    let time = Box::leak(Box::new(
        xila::time::Manager::new(&testing_support::TimeDevice).unwrap(),
    ));
    let manager: &'static graphics::Manager = Box::leak(Box::new(
        graphics::initialize(
            time,
            &HeadlessDevice,
            &HeadlessDevice,
            graphics::input::InputKind::Pointer,
            320 * 16 * 4,
            false,
        )
        .await,
    ));
    MANAGER.get_or_init(|| manager)
}

#[allow(dead_code)] // Shared by the adapter suite, not the direct-core suite.
pub fn context(
    standard: &xila::executable::Standard<'static>,
    manager: Option<&'static graphics::Manager>,
) -> &'static xila::executable::ExecutableContext {
    let source = standard.context;
    Box::leak(Box::new(xila::executable::ExecutableContext {
        task_manager: source.task_manager,
        users_manager: source.users_manager,
        virtual_file_system: source.virtual_file_system,
        graphics_manager: manager,
        network_manager: source.network_manager,
        formats: source.formats,
        time_manager: source.time_manager,
    }))
}

/// Depth-first search for the first label whose text bytes satisfy `matches`.
#[allow(dead_code)]
pub unsafe fn find_label_matching(
    root: *mut graphics::lvgl::lv_obj_t,
    matches: &impl Fn(&[u8]) -> bool,
) -> *mut graphics::lvgl::lv_obj_t {
    unsafe {
        if graphics::lvgl::lv_obj_has_class(root, &graphics::lvgl::lv_label_class)
            && matches(
                core::ffi::CStr::from_ptr(graphics::lvgl::lv_label_get_text(root)).to_bytes(),
            )
        {
            return root;
        }
        for index in 0..graphics::lvgl::lv_obj_get_child_count(root) {
            let found = find_label_matching(
                graphics::lvgl::lv_obj_get_child(root, index as i32),
                matches,
            );
            if !found.is_null() {
                return found;
            }
        }
        core::ptr::null_mut()
    }
}

/// First label whose text equals `text`.
#[allow(dead_code)]
pub unsafe fn find_label(
    root: *mut graphics::lvgl::lv_obj_t,
    text: &str,
) -> *mut graphics::lvgl::lv_obj_t {
    unsafe { find_label_matching(root, &|label| label == text.as_bytes()) }
}

/// First label whose text contains `text`.
#[allow(dead_code)]
pub unsafe fn find_label_contains(
    root: *mut graphics::lvgl::lv_obj_t,
    text: &str,
) -> *mut graphics::lvgl::lv_obj_t {
    unsafe {
        find_label_matching(root, &|label| {
            label
                .windows(text.len())
                .any(|window| window == text.as_bytes())
        })
    }
}

/// First button whose direct child label equals `caption`.
#[allow(dead_code)]
pub unsafe fn find_button(
    root: *mut graphics::lvgl::lv_obj_t,
    caption: &str,
) -> *mut graphics::lvgl::lv_obj_t {
    unsafe {
        if graphics::lvgl::lv_obj_has_class(root, &graphics::lvgl::lv_button_class) {
            for index in 0..graphics::lvgl::lv_obj_get_child_count(root) {
                let child = graphics::lvgl::lv_obj_get_child(root, index as i32);
                if graphics::lvgl::lv_obj_has_class(child, &graphics::lvgl::lv_label_class)
                    && core::ffi::CStr::from_ptr(graphics::lvgl::lv_label_get_text(child))
                        .to_bytes()
                        == caption.as_bytes()
                {
                    return root;
                }
            }
        }
        for index in 0..graphics::lvgl::lv_obj_get_child_count(root) {
            let found = find_button(
                graphics::lvgl::lv_obj_get_child(root, index as i32),
                caption,
            );
            if !found.is_null() {
                return found;
            }
        }
        core::ptr::null_mut()
    }
}

/// Polls the first window until a label satisfies `matches`, or returns `false`.
#[allow(dead_code)]
pub async fn try_wait_label_matching(
    manager: &graphics::Manager,
    attempts: usize,
    delay: core::time::Duration,
    matches: impl Fn(&[u8]) -> bool,
) -> bool {
    for _ in 0..attempts {
        let found = manager
            .with_lvgl(|lvgl| {
                if manager.get_window_count(lvgl)? == 0 {
                    return Ok(false);
                }
                let root = manager.get_window_identifier(lvgl, 0)? as *mut graphics::lvgl::lv_obj_t;
                Ok(unsafe { !find_label_matching(root, &matches).is_null() })
            })
            .await
            .unwrap();
        if found {
            return true;
        }
        xila::task::sleep(delay).await;
    }
    false
}

/// Sends one close request to the first window.
#[allow(dead_code)]
pub async fn send_close(manager: &graphics::Manager) {
    let root = manager
        .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
        .await
        .unwrap();
    manager
        .with_lvgl(|lvgl| manager.send_window_close_request(lvgl, root))
        .await
        .unwrap();
}

/// Waits for `handle` to exit with status 0 and close all windows.
#[allow(dead_code)]
pub async fn wait_join(
    manager: &graphics::Manager,
    handle: xila::task::JoinHandle<isize>,
    attempts: usize,
    delay: core::time::Duration,
    name: &str,
) {
    let mut join = core::pin::pin!(handle.join());
    for _ in 0..attempts {
        if let core::task::Poll::Ready(status) =
            core::future::poll_fn(|context| core::task::Poll::Ready(join.as_mut().poll(context)))
                .await
        {
            assert_eq!(status, 0);
            assert_eq!(
                manager
                    .with_lvgl(|lvgl| manager.get_window_count(lvgl))
                    .await
                    .unwrap(),
                0
            );
            return;
        }
        xila::task::sleep(delay).await;
    }
    panic!("{name} did not exit");
}

/// Sends one close request and waits for the guest to exit.
#[allow(dead_code)]
pub async fn close_and_join(
    manager: &graphics::Manager,
    handle: xila::task::JoinHandle<isize>,
    attempts: usize,
    delay: core::time::Duration,
    name: &str,
) {
    send_close(manager).await;
    wait_join(manager, handle, attempts, delay, name).await;
}
