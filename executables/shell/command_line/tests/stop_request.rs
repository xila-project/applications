//! A stop request ends each kind of command, in each build.
//!
//! The tests use the shutdown of Core: it asks each task to stop, commits the
//! storage and restarts the device.

#![cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]

use core::{
    num::NonZeroUsize,
    task::{Context, Poll},
    time::Duration,
};
use std::{sync::Mutex, time::Instant};

use command_line_shell::Shell;
use drivers_peripherals::{mount_peripheral, power::PowerHandle};
use peripherals::power::{self, PowerController};
use xila::{
    executable::{ExecutableTrait, MainFuture, Standard, mount_executables},
    file_system::{
        AccessFlags, Attributes, DirectBaseOperations, DirectCharacterDevice, FileSystemOperations,
        MemoryDevice, MountOperations, Path, Permissions, Size,
    },
    io_error::Result,
    lifecycle::{Action, Controller, POWER_DEVICE_PATH, Supervisor},
    task,
    virtual_file_system::{self, File},
};

testing_support::instantiate_global_allocator!();

/// The time limit of the shutdown. A command that does not stop uses it fully.
const BUDGET: Duration = Duration::from_secs(5);
/// The status of a command that a stop request ended.
const STOPPED: core::result::Result<(), NonZeroUsize> = Err(NonZeroUsize::new(130).unwrap());

/// A console on which a person typed some text and does not type more.
struct Console(Mutex<&'static [u8]>);

impl MountOperations for Console {}
impl DirectCharacterDevice for Console {}

impl DirectBaseOperations for Console {
    fn read(&self, _: &mut Context<'_>, output: &mut [u8], _: Size) -> Poll<Result<usize>> {
        let mut input = self.0.lock().unwrap();
        if input.is_empty() {
            return Poll::Pending;
        }
        let size = input.len().min(output.len());
        output[..size].copy_from_slice(&input[..size]);
        *input = &input[size..];
        Poll::Ready(Ok(size))
    }

    fn write(&self, _: &mut Context<'_>, buffer: &[u8], _: Size) -> Poll<Result<usize>> {
        Poll::Ready(Ok(buffer.len()))
    }
}

struct RestartDevice;

impl PowerController for RestartDevice {
    fn capabilities(&self) -> u8 {
        // The bit of the restart, see `PowerController::capabilities`.
        1 << 1
    }

    fn restart(&mut self, _: u8) -> core::result::Result<(), power::Error> {
        Ok(())
    }
}

/// A program that ends with status 3 after a stop request.
struct Program;

impl ExecutableTrait for Program {
    fn main(standard: Standard<'static>, _: Vec<String>) -> MainFuture {
        Box::pin(async move {
            let manager = standard.context.task_manager;
            let task = manager.get_current_task_identifier().await;
            while !manager.termination_requested(task) {
                task::Manager::sleep(Duration::from_millis(5)).await;
            }
            Err(NonZeroUsize::new(3).unwrap())
        })
    }
}

/// Start `line` in a shell with the console `typed`, shut the device down, and
/// return the status of the shell. The shutdown must succeed before its limit.
async fn shut_down_during(
    mut standard: Standard<'static>,
    line: &'static str,
    typed: &'static [u8],
) -> core::result::Result<(), NonZeroUsize> {
    let context = standard.context;
    let file_system = context.virtual_file_system;
    let manager = context.task_manager;
    let task = manager.get_current_task_identifier().await;
    for (path, console) in [
        ("/devices/console", typed),
        // A command that asks a server for a page opens this device.
        ("/devices/network/http_client", b"".as_slice()),
    ] {
        file_system
            .mount_character_device(task, path, Console(Mutex::new(console)))
            .await
            .unwrap();
    }
    mount_peripheral(
        file_system,
        task,
        POWER_DEVICE_PATH,
        PowerHandle::new(RestartDevice),
    )
    .await
    .unwrap();
    standard.standard_in = File::open(
        file_system,
        task,
        "/devices/console",
        AccessFlags::Read.into(),
    )
    .await
    .unwrap();

    manager
        .set_environment_variable(task, "User", "root")
        .unwrap();
    let (shell, _) = manager
        .spawn(task, "Shell", None, move |_| async move {
            Shell::new(standard)
                .await
                .main(vec!["-c".into(), line.into()])
                .await
        })
        .await
        .unwrap();
    task::Manager::sleep(Duration::from_millis(100)).await;
    assert!(!shell.is_finished(), "{line} does not wait");

    let controller = Controller::new();
    controller.request(Action::Restart, 0).unwrap();
    let start = Instant::now();
    let supervisor = Supervisor {
        virtual_file_system: file_system,
        time_manager: context.time_manager,
        task,
        services: &[],
        budget: BUDGET,
    };
    assert_eq!(supervisor.run(&controller, &mut ()).await, Ok(()), "{line}");
    assert!(
        start.elapsed() < BUDGET / 2,
        "{line}: {:?}",
        start.elapsed()
    );
    shell.join().await
}

async fn assert_stops(line: &'static str) {
    let standard = testing::initialize(false, false).await;
    assert_eq!(shut_down_during(standard, line, b"text\n").await, STOPPED);
}

#[task::test]
async fn a_shutdown_ends_a_command_that_reads_the_console() {
    assert_stops("cat").await;
}

#[task::test]
async fn a_shutdown_ends_a_command_that_waits_for_a_time() {
    assert_stops("sleep 60").await;
}

/// `cat` waits for space in the pipe, because `sleep` does not read it. The
/// status is the one of the last stage.
#[task::test]
async fn a_shutdown_ends_all_the_stages_of_a_pipeline() {
    let standard = testing::initialize(false, false).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    File::write_to_path(context.virtual_file_system, task, "/long", &[b'a'; 4096])
        .await
        .unwrap();
    assert_eq!(
        shut_down_during(standard, "cat /long | sleep 60", b"").await,
        STOPPED
    );
}

#[cfg(feature = "network")]
#[task::test]
async fn a_shutdown_ends_a_command_that_waits_for_a_server() {
    assert_stops("web_request http://example.org/").await;
}

/// The shell does not start the next command and does not hide the status.
#[task::test]
async fn a_shutdown_ends_the_command_line() {
    assert_stops("cat; echo next > /next; true").await;
}

/// The shell waits for a program, which gets its own stop request.
#[task::test]
async fn a_shutdown_waits_for_a_program_of_the_shell() {
    let standard = testing::initialize(false, false).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    mount_executables!(
        context,
        context.virtual_file_system,
        task,
        &[(&"/applications/executables/program", Program)]
    )
    .await
    .unwrap();
    assert_eq!(
        shut_down_during(standard, "/applications/executables/program", b"").await,
        Err(NonZeroUsize::new(3).unwrap())
    );
}

/// `cat > file` waits for the console. The shutdown closes the file, and the
/// file has its content after a new start of the device.
#[task::test]
async fn a_shutdown_keeps_the_text_that_a_command_wrote() {
    const TEXT: &[u8] = b"first line\nsecond line\n";
    let standard = testing::initialize(false, false).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    let storage = MemoryDevice::<512>::new_static(1024 * 512);
    let options = || little_fs::Options::new(256);
    let file_system = little_fs::FileSystem::new_format(storage, options()).unwrap();
    file_system
        .set_attributes(
            Path::ROOT,
            &Attributes::new()
                .set_user(xila::users::UserIdentifier::ROOT)
                .set_group(xila::users::GroupIdentifier::ROOT)
                .set_permissions(Permissions::ALL_FULL),
        )
        .unwrap();
    context
        .virtual_file_system
        .mount_file_system(file_system, "/storage", task)
        .await
        .unwrap();

    let status = shut_down_during(standard, "cat > /storage/notes", TEXT).await;
    assert_eq!(status, STOPPED);

    let restarted = virtual_file_system::initialize(
        context.task_manager,
        context.users_manager,
        context.time_manager,
        little_fs::FileSystem::new(storage, options()).unwrap(),
    )
    .unwrap();
    let mut content = Vec::new();
    File::read_from_path(&restarted, task, "/notes", &mut content)
        .await
        .unwrap();
    assert_eq!(content, TEXT);
}
