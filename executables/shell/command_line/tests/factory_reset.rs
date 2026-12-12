// The restart request changes the lifecycle controller for the entire process.
#![cfg(all(
    feature = "factory-reset",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]

use core::task::{Context, Poll};
use std::sync::Mutex;

use command_line_shell::Shell;
use device::power::Capabilities;
use drivers_peripherals::{mount_peripheral, power::PowerHandle};
use peripherals::power::{self, PowerController};
use xila::{
    file_system::{
        AccessFlags, ControlCommand, ControlCommandIdentifier, DirectBaseOperations,
        DirectCharacterDevice, MountOperations, Size,
        character_device::{GET_TERMINAL_ATTRIBUTES, TerminalAttributes},
    },
    io_error::{Kind, Result},
    lifecycle::{self, Action, State},
    shared::AnyByLayout,
    task,
    virtual_file_system::File,
};

testing_support::instantiate_global_allocator!();

struct Terminal(Mutex<&'static [u8]>);

impl MountOperations for Terminal {}
impl DirectCharacterDevice for Terminal {}

impl DirectBaseOperations for Terminal {
    fn read(&self, _: &mut Context<'_>, output: &mut [u8], _: Size) -> Poll<Result<usize>> {
        let mut input = self.0.lock().unwrap();
        let size = input.len().min(output.len());
        output[..size].copy_from_slice(&input[..size]);
        *input = &input[size..];
        Poll::Ready(Ok(size))
    }

    fn write(&self, _: &mut Context<'_>, _: &[u8], _: Size) -> Poll<Result<usize>> {
        Poll::Ready(Err(Kind::Unsupported))
    }

    fn control(
        &self,
        _: &mut Context<'_>,
        command: ControlCommandIdentifier,
        _: &AnyByLayout,
        output: &mut AnyByLayout,
    ) -> Poll<Result<()>> {
        xila::file_system::ready(|| {
            if command != GET_TERMINAL_ATTRIBUTES::IDENTIFIER {
                return Err(Kind::Unsupported);
            }
            *GET_TERMINAL_ATTRIBUTES::cast_output(output)? = TerminalAttributes::INTERACTIVE;
            Ok(())
        })
    }
}

struct RestartDevice;

impl PowerController for RestartDevice {
    fn capabilities(&self) -> u8 {
        Capabilities::RESTART.0
    }

    fn restart(&mut self, _: u8) -> core::result::Result<(), power::Error> {
        Ok(())
    }
}

#[task::test]
async fn factory_reset_refuses_redirected_input_and_restarts_after_terminal_confirmation() {
    let mut standard = testing::initialize(false, false).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    let file_system = context.virtual_file_system;
    let terminal = "/devices/reset_terminal";
    file_system
        .mount_character_device(task, terminal, Terminal(Mutex::new(b"yes\r\n")))
        .await
        .unwrap();
    standard.standard_in = File::open(file_system, task, terminal, AccessFlags::Read.into())
        .await
        .unwrap();
    mount_peripheral(
        file_system,
        task,
        lifecycle::POWER_DEVICE_PATH,
        PowerHandle::new(RestartDevice),
    )
    .await
    .unwrap();

    let personal_file = "/data/shared/reset-test";
    File::write_to_path(file_system, task, personal_file, b"erase")
        .await
        .unwrap();
    File::write_to_path(file_system, task, "/temporary/reset-answer", b"yes\n")
        .await
        .unwrap();

    let mut shell = Shell::new(standard).await;
    for command in [
        "echo yes | reset --factory",
        "reset --factory < /temporary/reset-answer",
    ] {
        assert!(shell.main(vec!["-c".into(), command.into()]).await.is_err());
        assert!(file_system.get_statistics(&personal_file).await.is_ok());
        assert!(lifecycle::SYSTEM.is_running());
    }

    assert!(
        shell
            .main(vec!["-c".into(), "reset --factory; false".into()])
            .await
            .is_ok()
    );
    assert_eq!(
        file_system.get_statistics(&personal_file).await,
        Err(Kind::NotFound)
    );
    assert_eq!(lifecycle::SYSTEM.state(), State::Requested);
    assert_eq!(lifecycle::SYSTEM.action(), Some(Action::Restart));
}
