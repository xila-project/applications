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
