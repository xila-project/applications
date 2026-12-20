//! The `log` command against the `/devices/log` device node of Core.

#![cfg(all(
    feature = "log-command",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]

extern crate alloc;

use alloc::{format, string::String};
use core::time::Duration;

use embassy_futures::{
    join::join,
    select::{Either, select},
};
use xila::{
    executable::{ExecutableContext, Standard},
    file_system::{AccessFlags, CreateFlags, Flags},
    log::{self, ring::RingBuffer},
    task,
    users::{GroupIdentifier, UserIdentifier, names::SUDO_GROUP_IDENTIFIER},
    virtual_file_system::File,
};

static RING: RingBuffer<2048> = RingBuffer::new();

/// Runs one command in a new Shell, as `root`, with an empty standard input.
/// Returns whether the command succeeded and its standard output.
async fn run(context: &'static ExecutableContext, arguments: &[&str]) -> (bool, String) {
    let (succeeded, output, _) = run_shell(context, UserIdentifier::ROOT, "", arguments).await;
    (succeeded, output)
}

/// Runs a new Shell as `user`, with `input` as its standard input. Returns
/// whether it succeeded, its standard output and its standard error. A Shell
/// that does not end within the time limit counts as not successful.
async fn run_shell(
    context: &'static ExecutableContext,
    user: UserIdentifier,
    input: &str,
    arguments: &[&str],
) -> (bool, String, String) {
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
    let mut writer = File::open(filesystem, task, "/input", flags).await.unwrap();
    assert_eq!(writer.write(input.as_bytes()).await.unwrap(), input.len());
    writer.close(filesystem).await.unwrap();
    let input = File::open(filesystem, task, "/input", AccessFlags::Read.into())
        .await
        .unwrap();
    let standard = Standard::new(context, input, output, errors);

    context.task_manager.set_user(task, user).unwrap();
    let mut shell = command_line_shell::Shell::new(standard).await;
    let arguments = arguments.iter().map(|&value| String::from(value)).collect();
    let limit = task::Manager::sleep(Duration::from_millis(600));
    let succeeded = matches!(
        select(shell.main(arguments), limit).await,
        Either::First(Ok(()))
    );
    drop(shell);
    context
        .task_manager
        .set_user(task, UserIdentifier::ROOT)
        .unwrap();

    let output = read_to_string(context, "/output").await;
    let errors = read_to_string(context, "/errors").await;
    (succeeded, output, errors)
}

async fn read_to_string(context: &'static ExecutableContext, path: &str) -> String {
    let filesystem = &context.virtual_file_system;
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

    // `--follow` prints the lines that come while it runs.
    let later = async {
        task::Manager::sleep(Duration::from_millis(200)).await;
        log::warning!(target: "sample", "a later line");
    };
    let ((ended, text), ()) = join(run(context, &["log", "--follow"]), later).await;
    assert!(!ended);
    assert!(text.contains("a later line"), "{text}");

    // The whole line that stops `--follow` stays out of the Shell.
    let input = format!("log --follow\n{}\necho survived\nexit\n", "x".repeat(200));
    let (succeeded, text, errors) = run_shell(context, UserIdentifier::ROOT, &input, &[]).await;
    assert!(succeeded, "{errors}");
    assert!(text.contains("survived"), "{text}");
    assert!(!errors.contains('x'), "{errors}");

    assert!(!run(context, &["log", "--clear", "--follow"]).await.0);

    // A member of the `sudo` group reads the lines but cannot remove them.
    let member = UserIdentifier::new(1000);
    context
        .users_manager
        .add_user(member, "member", GroupIdentifier::ROOT, "/")
        .await
        .unwrap();
    context
        .users_manager
        .add_to_group(member, SUDO_GROUP_IDENTIFIER)
        .await
        .unwrap();
    let (succeeded, text, errors) = run_shell(context, member, "", &["log"]).await;
    assert!(succeeded, "{errors}");
    assert!(text.contains("a later line"), "{text}");
    assert!(!run_shell(context, member, "", &["log", "--clear"]).await.0);
    let (_, text) = run(context, &["log"]).await;
    assert!(text.contains("a later line"), "{text}");
}
