//! In its own test binary: the graphics manager is a single instance for each process.
extern crate alloc;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use xila::task;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
testing_support::instantiate_global_allocator!();

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[task::test]
/// A failed setup leaves no window and frees the graphics lock. The window can go through the
/// explicit delete or the deferred delete of `OwnedWindow::drop`: the test does not tell them apart.
async fn file_manager_setup_failure_leaves_no_window_and_frees_the_lock() {
    let standard = testing::initialize(true, false).await;
    let graphics = standard.context.graphics_manager.expect("graphics manager");
    let window_count = || async {
        graphics
            .lock()
            .await
            .with_lvgl(|lvgl| graphics.get_window_count(lvgl))
            .expect("graphics access")
            .expect("window count")
    };
    let before = window_count().await;
    // The window exists when the browser rejects the relative path.
    assert!(
        file_manager::FileManager::new(standard.context, "relative")
            .await
            .is_err()
    );
    assert!(graphics.try_lock().is_some(), "the graphics lock is free");
    assert_eq!(window_count().await, before, "the window is deleted");
}
