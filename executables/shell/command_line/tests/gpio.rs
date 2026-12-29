//! The `gpio` command against the `/devices/gpio` line nodes of Core.

#![cfg(all(
    feature = "gpio-command",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]

extern crate alloc;

use alloc::string::String;
use core::time::Duration;

use drivers_peripherals::{DeviceClass, gpio::GpioHandle};
use embassy_futures::{
    join::join,
    select::{Either, select},
};
use peripherals::gpio::{
    GpioController, GpioMock, InputConfig, LineCapabilities, LineId, PinState,
};
use xila::{
    executable::{ExecutableContext, Standard},
    file_system::{AccessFlags, CreateFlags, Flags},
    io_error::Kind,
    task::{self, signal::Signal},
    virtual_file_system::File,
};

const FULL_LINE: LineCapabilities = LineCapabilities {
    input: true,
    output: true,
    pull_up: true,
    pull_down: true,
    open_drain: true,
};

const NO_PULL_LINE: LineCapabilities = LineCapabilities {
    pull_up: false,
    pull_down: false,
    ..FULL_LINE
};

static CONTROLLER: GpioMock<2> = GpioMock::new([FULL_LINE, NO_PULL_LINE]);

async fn run(context: &'static ExecutableContext, arguments: &[&str]) -> (bool, String, String) {
    let task = context.task_manager.get_current_task_identifier().await;
    let input = File::open(
        context.virtual_file_system,
        task,
        "/devices/standard_io/null",
        AccessFlags::Read.into(),
    )
    .await
    .unwrap();
    run_with_input(context, arguments, input).await
}

async fn run_with_input(
    context: &'static ExecutableContext,
    arguments: &[&str],
    input: File<'static>,
) -> (bool, String, String) {
    let filesystem = context.virtual_file_system;
    let task = context.task_manager.get_current_task_identifier().await;
    let flags = Flags::new(
        AccessFlags::READ_WRITE,
        Some(CreateFlags::CREATE_TRUNCATE),
        None,
    );
    let output = File::open(filesystem, task, "/gpio_output", flags)
        .await
        .unwrap();
    let errors = File::open(filesystem, task, "/gpio_errors", flags)
        .await
        .unwrap();
    let standard = Standard::new(context, input, output, errors);

    let mut shell = command_line_shell::Shell::new(standard).await;
    let arguments = arguments.iter().map(|&value| String::from(value)).collect();
    let limit = task::Manager::sleep(Duration::from_millis(600));
    let succeeded = match select(shell.main(arguments), limit).await {
        Either::First(result) => result.is_ok(),
        Either::Second(()) => panic!("the command did not end"),
    };
    drop(shell);

    let output = read_to_string(context, "/gpio_output").await;
    let errors = read_to_string(context, "/gpio_errors").await;
    (succeeded, output, errors)
}

async fn read_to_string(context: &'static ExecutableContext, path: &str) -> String {
    let filesystem = context.virtual_file_system;
    let task = context.task_manager.get_current_task_identifier().await;
    let mut file = File::open(filesystem, task, path, AccessFlags::Read.into())
        .await
        .unwrap();
    let mut text = String::new();
    let mut buffer = [0; 256];
    loop {
        let count = file.read(&mut buffer).await.unwrap();
        if count == 0 {
            return text;
        }
        text.push_str(core::str::from_utf8(&buffer[..count]).unwrap());
    }
}

async fn write_and_interrupt(
    context: &'static ExecutableContext,
    level: &str,
    expected_high: bool,
) {
    let filesystem = context.virtual_file_system;
    let task = context.task_manager.get_current_task_identifier().await;
    let line = LineId::new(0);

    let stop = async {
        // Wait until `gpio write` has opened and configured the line.
        while CONTROLLER
            .request_input(line, InputConfig::default())
            .is_ok()
        {
            task::yield_now().await;
        }

        // While held, the node refuses a second opening and the mock refuses
        // input level updates because the line is reserved as an output.
        let busy = File::open(
            filesystem,
            task,
            "/devices/gpio/pin0",
            AccessFlags::READ_WRITE.into(),
        )
        .await;
        assert!(matches!(busy, Err(Kind::ResourceBusy)));
        assert!(CONTROLLER.set_input_level(line, PinState::Low).is_err());

        context
            .task_manager
            .send_signal(task, Signal::Interrupt)
            .unwrap();
    };

    let ((succeeded, output, errors), ()) =
        join(run(context, &["gpio", "write", "pin0", level]), stop).await;
    assert!(!succeeded);
    assert!(errors.is_empty(), "{errors}");
    assert!(output.is_empty(), "{output}");

    // Consume the interrupt signal before the next sub-test.
    assert_eq!(
        context.task_manager.pop_signal(task),
        Ok(Some(Signal::Interrupt))
    );

    // Closing the node on stop releases the line back to the controller.
    let input = CONTROLLER
        .request_input(line, InputConfig::default())
        .unwrap();
    drop(input);

    // Reading the line through the node confirms the output level persisted.
    let expected = if expected_high { "1\n" } else { "0\n" };
    let (succeeded, read_output, read_errors) = run(context, &["gpio", "read", "pin0"]).await;
    assert!(succeeded, "{read_errors}");
    assert_eq!(read_output, expected);
}

/// Without `terminal-interrupt`, nothing sends a signal for Control+C: the
/// command must take the byte, or the empty line of the terminal, from its input.
#[cfg(not(feature = "terminal-interrupt"))]
async fn write_and_type(context: &'static ExecutableContext, key: u8) {
    let line = LineId::new(0);
    let (reader, mut writer) = File::create_unnamed_pipe(
        context.virtual_file_system,
        16,
        xila::file_system::StateFlags::from_bits_truncate(0),
    )
    .unwrap();

    let type_key = async {
        // Wait until `gpio write` has opened and configured the line.
        while CONTROLLER
            .request_input(line, InputConfig::default())
            .is_ok()
        {
            task::yield_now().await;
        }
        writer.write(&[key]).await.unwrap();
    };

    let ((succeeded, _, errors), ()) = join(
        run_with_input(context, &["gpio", "write", "pin0", "1"], reader),
        type_key,
    )
    .await;
    assert!(succeeded, "key {key}: {errors}");

    // The command released the line.
    drop(
        CONTROLLER
            .request_input(line, InputConfig::default())
            .unwrap(),
    );
}

#[task::test]
async fn gpio_reads_writes_validates_and_stops_on_interrupt() {
    testing_support::instantiate_global_allocator!();

    let standard = testing::initialize(false, false).await;
    let context = standard.context;
    let filesystem = context.virtual_file_system;
    let task = context.task_manager.get_current_task_identifier().await;
    let line0 = LineId::new(0);

    GpioHandle::new(&CONTROLLER, line0)
        .mount(filesystem, task, "pin0")
        .await
        .unwrap();
    GpioHandle::new(&CONTROLLER, LineId::new(1))
        .mount(filesystem, task, "pin1")
        .await
        .unwrap();

    // Read low and high levels.
    CONTROLLER.set_input_level(line0, PinState::Low).unwrap();
    let (succeeded, output, errors) = run(context, &["gpio", "read", "pin0"]).await;
    assert!(succeeded, "{errors}");
    assert_eq!(output, "0\n");

    CONTROLLER.set_input_level(line0, PinState::High).unwrap();
    let (succeeded, output, errors) = run(context, &["gpio", "read", "pin0"]).await;
    assert!(succeeded, "{errors}");
    assert_eq!(output, "1\n");

    // Pull options are accepted when supported and rejected otherwise.
    let (succeeded, output, errors) = run(context, &["gpio", "read", "pin0", "--pull", "up"]).await;
    assert!(succeeded, "{errors}");
    assert_eq!(output, "1\n");

    let (succeeded, output, errors) =
        run(context, &["gpio", "read", "pin0", "--pull", "down"]).await;
    assert!(succeeded, "{errors}");
    assert_eq!(output, "1\n");

    let (succeeded, _, errors) = run(context, &["gpio", "read", "pin1", "--pull", "up"]).await;
    assert!(!succeeded);
    assert!(!errors.is_empty());

    let (succeeded, _, errors) = run(context, &["gpio", "read", "pin1", "--pull", "down"]).await;
    assert!(!succeeded);
    assert!(!errors.is_empty());

    // Write holds the level until Control+C, then releases the line.
    write_and_interrupt(context, "1", true).await;
    write_and_interrupt(context, "0", false).await;
    #[cfg(not(feature = "terminal-interrupt"))]
    for key in [3, b'\n'] {
        write_and_type(context, key).await;
    }

    // Missing line and path traversal fail.
    let (succeeded, _, errors) = run(context, &["gpio", "read", "missing"]).await;
    assert!(!succeeded);
    assert!(!errors.is_empty());

    let (succeeded, _, errors) = run(context, &["gpio", "read", "../gpio_output"]).await;
    assert!(!succeeded);
    assert!(!errors.is_empty());

    // Busy line fails for both read and write, then succeeds once released.
    let holder = File::open(
        filesystem,
        task,
        "/devices/gpio/pin0",
        AccessFlags::READ_WRITE.into(),
    )
    .await
    .unwrap();
    let (succeeded, _, errors) = run(context, &["gpio", "read", "pin0"]).await;
    assert!(!succeeded);
    assert!(!errors.is_empty());
    let (succeeded, _, errors) = run(context, &["gpio", "write", "pin0", "1"]).await;
    assert!(!succeeded);
    assert!(!errors.is_empty());
    holder.close(filesystem).await.unwrap();

    CONTROLLER.set_input_level(line0, PinState::Low).unwrap();
    let (succeeded, output, errors) = run(context, &["gpio", "read", "pin0"]).await;
    assert!(succeeded, "{errors}");
    assert_eq!(output, "0\n");
}
