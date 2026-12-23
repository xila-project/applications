extern crate alloc;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use xila::task;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[ignore]
#[task::test]
async fn main() {
    testing_support::instantiate_global_allocator!();

    use command_line_shell::ShellExecutable;
    use terminal::TerminalExecutable;
    use xila::executable;
    use xila::executable::mount_executables;

    let standard = testing::initialize(true, false).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    let virtual_file_system = &context.virtual_file_system;

    mount_executables!(
        context,
        virtual_file_system,
        task,
        &[
            (
                &"/applications/executables/terminal",
                TerminalExecutable::new(virtual_file_system, task)
                    .await
                    .unwrap()
            ),
            (
                &"/applications/executables/command_line_shell",
                ShellExecutable
            ),
        ]
    )
    .await
    .unwrap();

    let result = executable::execute(
        context,
        "/applications/executables/terminal",
        vec![],
        standard,
        None,
    )
    .await
    .unwrap()
    .join()
    .await;

    assert!(result == 0);
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[task::test]
async fn stops_on_a_termination_request() {
    use core::time::Duration;
    use xila::executable::ExecutableTrait;
    use xila::executable::mount_executables;

    let standard = testing::initialize(true, false).await;
    let context = standard.context;
    mount_executables!(
        context,
        &context.virtual_file_system,
        context.task_manager.get_current_task_identifier().await,
        &[(
            &"/applications/executables/command_line_shell",
            command_line_shell::ShellExecutable
        ),]
    )
    .await
    .unwrap();
    let task_manager = standard.context.task_manager;
    let parent = task_manager.get_current_task_identifier().await;
    let graphics_manager = xila::graphics::ffi_manager();
    let windows = || graphics_manager.with_lvgl(|lvgl| graphics_manager.get_window_count(lvgl));
    let baseline_windows = windows().await.unwrap();
    let (application, identifier) = task_manager
        .spawn(parent, "Terminal", None, move |_| {
            terminal::TerminalExecutable::main(standard, vec![])
        })
        .await
        .unwrap();
    // Let the application wait for its events.
    task::sleep(Duration::from_millis(500)).await;
    assert!(!application.is_finished());

    task_manager
        .send_signal(identifier, task::signal::Signal::Termination)
        .unwrap();
    for _ in 0..500 {
        if application.is_finished() {
            break;
        }
        task::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        application.is_finished(),
        "the application ignored the request"
    );
    assert!(application.join().await.is_ok());
    assert_eq!(
        windows().await.unwrap(),
        baseline_windows,
        "the window stays after the application"
    );
}
