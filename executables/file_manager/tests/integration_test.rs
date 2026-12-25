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
async fn opens_the_root_directory_in_browse_mode() {
    let standard = testing::initialize(true, false).await;
    let manager = file_manager::FileManager::new(standard.context, "/")
        .await
        .expect("file manager setup");
    let graphics_manager = manager
        .context()
        .graphics_manager
        .expect("graphics manager");
    let mut guard = graphics_manager.lock().await;
    guard
        .with_lvgl(|_lvgl| {
            // SAFETY: the graphics lock is held for the whole session, and the
            // borrowed directory is consumed before the session ends.
            let browser = unsafe { manager.browser().as_ref() };
            assert_eq!(unsafe { browser.directory() }, Some("/"));
            assert!(browser.row_count() > 0);
        })
        .expect("LVGL session");
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[task::test]
async fn stops_on_a_termination_request() {
    use core::time::Duration;
    use xila::executable::{ExecutableTrait, Standard};

    let standard = testing::initialize(true, false).await;
    let task_manager = standard.context.task_manager;
    let parent = task_manager.get_current_task_identifier().await;
    let (application, identifier) = task_manager
        .spawn(parent, "Files", None, move |_| {
            let future = file_manager::FileManagerExecutable::main(standard, vec![]);
            // The program keeps this future as long as its window. The future must not hold the
            // standard streams, which an async function stores two times.
            let size = size_of_val(&*future);
            let limit = size_of::<file_manager::FileManager>() + 2 * size_of::<Standard>();
            assert!(size < limit, "{size} bytes, limit {limit}");
            future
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
}
