// The restart request changes the lifecycle controller for the entire process,
// so each test needs its own process.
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
    task::{self, signal::Signal},
    virtual_file_system::{self, File},
};

testing_support::instantiate_global_allocator!();

struct Terminal {
    input: Mutex<&'static [u8]>,
    /// The task that gets a stop request with the last byte of the input.
    stop: Option<(&'static task::Manager, task::TaskIdentifier)>,
}

impl MountOperations for Terminal {}
impl DirectCharacterDevice for Terminal {}

impl DirectBaseOperations for Terminal {
    fn read(&self, _: &mut Context<'_>, output: &mut [u8], _: Size) -> Poll<Result<usize>> {
        let mut input = self.input.lock().unwrap();
        let size = input.len().min(output.len());
        output[..size].copy_from_slice(&input[..size]);
        *input = &input[size..];
        if let Some((manager, task)) = self.stop.filter(|_| size != 0 && input.is_empty()) {
            manager.send_signal(task, Signal::Termination).unwrap();
        }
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

const PERSONAL_FILE: &str = "/data/shared/reset-test";

struct RestartDevice;

impl PowerController for RestartDevice {
    fn capabilities(&self) -> u8 {
        Capabilities::RESTART.0
    }

    fn restart(&mut self, _: u8) -> core::result::Result<(), power::Error> {
        Ok(())
    }
}

/// Start a shell as root on a terminal that gives the confirmation, with a
/// personal file in the storage.
async fn shell(stop: bool) -> (Shell, &'static virtual_file_system::VirtualFileSystem) {
    let mut standard = testing::initialize(false, false).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    let file_system = context.virtual_file_system;
    let terminal = "/devices/reset_terminal";
    file_system
        .mount_character_device(
            task,
            terminal,
            Terminal {
                input: Mutex::new(b"yes\r\n"),
                stop: stop.then_some((context.task_manager, task)),
            },
        )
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

    File::write_to_path(file_system, task, PERSONAL_FILE, b"erase")
        .await
        .unwrap();
    File::write_to_path(file_system, task, "/temporary/reset-answer", b"yes\n")
        .await
        .unwrap();
    (Shell::new(standard).await, file_system)
}

async fn assert_reset(file_system: &virtual_file_system::VirtualFileSystem) {
    assert_eq!(
        file_system.get_statistics(&PERSONAL_FILE).await,
        Err(Kind::NotFound)
    );
    assert_eq!(lifecycle::SYSTEM.state(), State::Requested);
    assert_eq!(lifecycle::SYSTEM.action(), Some(Action::Restart));
}

#[task::test]
async fn factory_reset_refuses_redirected_input_and_restarts_after_terminal_confirmation() {
    let (mut shell, file_system) = shell(false).await;
    for command in [
        "echo yes | reset --factory",
        "reset --factory < /temporary/reset-answer",
    ] {
        assert!(shell.main(vec!["-c".into(), command.into()]).await.is_err());
        assert!(file_system.get_statistics(&PERSONAL_FILE).await.is_ok());
        assert!(lifecycle::SYSTEM.is_running());
    }

    assert!(
        shell
            .main(vec!["-c".into(), "reset --factory; false".into()])
            .await
            .is_ok()
    );
    assert_reset(file_system).await;
}

/// The stop request comes after the confirmation and before the erase.
#[task::test]
async fn a_stop_request_does_not_end_an_erase_that_started() {
    let (mut shell, file_system) = shell(true).await;
    assert!(
        shell
            .main(vec!["-c".into(), "reset --factory".into()])
            .await
            .is_ok()
    );
    assert_reset(file_system).await;
}
