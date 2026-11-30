extern crate alloc;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use xila::task;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[ignore]
#[task::test]
async fn main() {
    testing_support::instantiate_global_allocator!();

    use xila::executable::{self, mount_executables};

    let standard = testing::initialize(true, false).await;
    let context = standard.context;
    let virtual_file_system = &context.virtual_file_system;
    let task = context.task_manager.get_current_task_identifier().await;

    mount_executables!(
        context,
        virtual_file_system,
        task,
        &[(
            &"/applications/executables/file_manager",
            file_manager::FileManagerExecutable
        ),]
    )
    .await
    .unwrap();

    let result = executable::execute(
        context,
        "/applications/executables/file_manager",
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
async fn file_manager_setup_failure_deletes_window_without_deadlocking() {
    let standard = testing::initialize(false, false).await;
    assert!(
        file_manager::FileManager::new(standard.context)
            .await
            .is_err()
    );
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[task::test]
async fn opens_the_root_directory_in_browse_mode() {
    let standard = testing::initialize(true, false).await;
    let manager = file_manager::FileManager::new(standard.context)
        .await
        .expect("file manager setup");
    assert_eq!(unsafe { manager.browser().as_ref().directory() }, Some("/"));
    assert!(unsafe { manager.browser().as_ref().row_count() } > 0);
}
