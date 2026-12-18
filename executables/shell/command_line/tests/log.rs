//! The `log` command against the `/devices/log` device node of Core.

#![cfg(all(
    feature = "log-command",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]

extern crate alloc;

use alloc::string::String;
use core::time::Duration;

use embassy_futures::select::{Either, select};
use xila::{
    executable::{ExecutableContext, Standard},
    file_system::{AccessFlags, CreateFlags, Flags},
    log::{self, ring::RingBuffer},
    task,
    virtual_file_system::File,
};

static RING: RingBuffer<2048> = RingBuffer::new();

/// Runs one command in a new Shell, with an empty standard input. Returns
/// whether the command succeeded and its standard output. A command that does
/// not end within the time limit counts as not successful.
async fn run(context: &'static ExecutableContext, arguments: &[&str]) -> (bool, String) {
    let filesystem = &context.virtual_file_system;
    let task = context.task_manager.get_current_task_identifier().await;
    let flags = Flags::new(
        AccessFlags::READ_WRITE,
        Some(CreateFlags::CREATE_TRUNCATE),
        None,
    );
    let output = File::open(filesystem, task, "/output", flags)
        .await
        .unwrap();
    let errors = File::open(filesystem, task, "/errors", flags)
        .await
        .unwrap();
    let input = File::open(filesystem, task, "/input", flags).await.unwrap();
    let standard = Standard::new(context, input, output, errors);
    let mut shell = command_line_shell::Shell::new(standard).await;
    let arguments = arguments.iter().map(|&value| String::from(value)).collect();
    let limit = task::Manager::sleep(Duration::from_millis(600));
    let succeeded = matches!(
        select(shell.main(arguments), limit).await,
        Either::First(Ok(()))
    );
    drop(shell);

    let mut reader = File::open(filesystem, task, "/output", AccessFlags::Read.into())
        .await
        .unwrap();
    let mut text = String::new();
    let mut buffer = [0; 256];
    loop {
        let count = reader.read(&mut buffer).await.unwrap();
        if count == 0 {
            return (succeeded, text);
        }
        text.push_str(core::str::from_utf8(&buffer[..count]).unwrap());
    }
}

#[task::test]
async fn log_prints_filters_and_controls_the_kept_lines() {
    testing_support::instantiate_global_allocator!();

    let standard = testing::initialize(false, false).await;
    let context = standard.context;
    let filesystem = &context.virtual_file_system;
    let task = context.task_manager.get_current_task_identifier().await;
    context
        .task_manager
        .set_environment_variable(task, "User", "administrator")
        .unwrap();
    log::ring::install(&RING, || Duration::from_millis(1_500));
    drivers_core::log::mount(filesystem, task).await.unwrap();

    log::ring::clear();
    log::warning!(target: "sample", "the printer is on fire");
    log::information!(target: "sample", "the printer is calm");

    let (succeeded, text) = run(context, &["log"]).await;
    assert!(succeeded);
    assert!(
        text.contains("[1.500] warning sample: the printer is on fire\n"),
        "{text}"
    );
    assert!(text.contains("information sample: the printer is calm\n"));

    let (succeeded, text) = run(context, &["log", "--level", "warning"]).await;
    assert!(succeeded);
    assert!(text.contains("on fire"), "{text}");
    assert!(!text.contains("calm"), "{text}");

    let arguments = ["log", "--console-level", "error", "--ring-level", "warning"];
    assert!(run(context, &arguments).await.0);
    let (succeeded, text) = run(context, &["log", "--levels"]).await;
    assert!(succeeded);
    assert_eq!(text, "console: error\nring: warning\n");

    assert!(run(context, &["log", "--clear"]).await.0);
    let (_, text) = run(context, &["log"]).await;
    assert!(!text.contains("printer"), "{text}");

    // The end of standard input does not end `--follow`.
    log::warning!(target: "sample", "one more line");
    let (ended, text) = run(context, &["log", "--follow"]).await;
    assert!(!ended);
    assert!(text.contains("one more line"), "{text}");

    assert!(!run(context, &["log", "--clear", "--follow"]).await.0);
}
