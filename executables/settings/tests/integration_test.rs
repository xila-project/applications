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

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[task::test]
async fn stops_on_a_termination_request() {
    use core::time::Duration;
    use xila::executable::{ExecutableTrait, Standard};

    let standard = testing::initialize(true, true).await;
    let task_manager = standard.context.task_manager;
    let parent = task_manager.get_current_task_identifier().await;
    let (application, identifier) = task_manager
        .spawn(parent, "Settings", None, move |_| {
            let future = settings::SettingsExecutable::main(standard, vec![]);
            // The program keeps this future as long as its window. The future must not hold the
            // standard streams, which an async function stores two times.
            let size = size_of_val(&*future);
            let limit = size_of::<settings::Settings>() + 2 * size_of::<Standard>();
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
