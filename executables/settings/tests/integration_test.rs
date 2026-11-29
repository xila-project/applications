extern crate alloc;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use xila::task;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[ignore]
#[task::test]
async fn main() {
    testing_support::instantiate_global_allocator!();

    use settings::SettingsExecutable;
    use xila::executable;
    use xila::executable::mount_executables;

    let standard = testing::initialize(true, true).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;

    mount_executables!(
        context,
        &context.virtual_file_system,
        task,
        &[(&"/applications/executables/settings", SettingsExecutable),]
    )
    .await
    .unwrap();

    let result = executable::execute(
        context,
        "/applications/executables/settings",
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
