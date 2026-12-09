//! Host heap that the Serpent guest uses. The test starts the real guest and
//! adds segment objects with the same LVGL calls that the guest makes, up to
//! the maximum length of the line, and prints the heap that each state uses.
//! It holds a single test, because the counters are process wide.
#![cfg(all(
    feature = "host",
    feature = "graphics",
    feature = "memory_32",
    not(feature = "memory_64")
))]
#![allow(clippy::disallowed_types, reason = "host-only integration test")]
#[path = "support/applications.rs"]
mod applications;
#[path = "support/heap.rs"]
mod heap;
#[path = "support/graphics.rs"]
mod support;

use core::time::Duration;
use heap::TRACKING_MEMORY_MANAGER;
use xila::graphics::{Manager, lvgl};
use xila::task;

/// Read the maximum line length from the source of the rules, so that the test
/// follows the constant instead of repeating it.
fn maximum_length() -> usize {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../serpent/src/game.rs"),
    )
    .unwrap();
    let line = source
        .lines()
        .find(|line| line.starts_with("pub const MAXIMUM_LENGTH: usize = "))
        .unwrap();
    line.rsplit('=')
        .next()
        .unwrap()
        .trim()
        .trim_end_matches(';')
        .parse()
        .unwrap()
}

unsafe fn find(
    root: *mut lvgl::lv_obj_t,
    predicate: &impl Fn(*mut lvgl::lv_obj_t) -> bool,
) -> *mut lvgl::lv_obj_t {
    unsafe {
        if predicate(root) {
            return root;
        }
        for index in 0..lvgl::lv_obj_get_child_count(root) {
            let found = find(lvgl::lv_obj_get_child(root, index as i32), predicate);
            if !found.is_null() {
                return found;
            }
        }
        core::ptr::null_mut()
    }
}

async fn wait_for_field(manager: &Manager) -> *mut lvgl::lv_obj_t {
    for _ in 0..1000 {
        let count = manager
            .with_lvgl(|lvgl| manager.get_window_count(lvgl))
            .await
            .unwrap();
        if count > 0 {
            let root = manager
                .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
                .await
                .unwrap() as *mut lvgl::lv_obj_t;
            let _lock = manager.synchronous_lock();
            let led = unsafe {
                find(root, &|object| {
                    lvgl::lv_obj_has_class(object, &lvgl::lv_led_class)
                })
            };
            if !led.is_null() {
                return unsafe { lvgl::lv_obj_get_parent(led) };
            }
        }
        xila::task::sleep(Duration::from_millis(10)).await;
    }
    panic!("Serpent did not start");
}

#[task::test]
async fn heap_of_the_guest_with_a_short_line_and_with_the_line_at_its_maximum_length() {
    let mut standard = testing::initialize(false, false).await;
    let manager = support::manager().await;
    let context = support::context(&standard, Some(manager));
    standard.context = context;
    let task = context.task_manager.get_current_task_identifier().await;
    let vfs = context.virtual_file_system;
    vfs.ensure_user_application_directories(task, xila::users::UserIdentifier::ROOT, "serpent")
        .await
        .unwrap();
    let binary = applications::build("xila-serpent").unwrap();
    testing::load_file(vfs, binary, "/applications/executables/serpent")
        .await
        .unwrap();
    xila::executable::mount_executables!(
        context,
        vfs,
        task,
        &[("/applications/executables/wasm", wasm::WasmExecutable)]
    )
    .await
    .unwrap();

    let before_launch = TRACKING_MEMORY_MANAGER.reset_peak_to_current();
    let handle = xila::executable::execute(
        context,
        "/applications/executables/wasm",
        vec![
            "--developer-mode".into(),
            "/applications/executables/serpent".into(),
            "--".into(),
            "--measure".into(),
        ],
        standard,
        None,
    )
    .await
    .unwrap();
    let field = wait_for_field(manager).await;
    xila::task::sleep(Duration::from_millis(300)).await;
    let short_line = TRACKING_MEMORY_MANAGER.current_live_bytes();
    let peak = TRACKING_MEMORY_MANAGER.peak_bytes();
    println!(
        "host heap with a line of 3 segments: {} bytes above the state before the launch (peak {} bytes)",
        short_line.saturating_sub(before_launch),
        peak.saturating_sub(before_launch)
    );

    // Add segments as the guest does for a growing line: create a LED, make it
    // not clickable, set its size and set its position.
    let maximum = maximum_length();
    let before_growth = short_line;
    unsafe {
        let _lock = manager.synchronous_lock();
        let size = lvgl::lv_obj_get_width(lvgl::lv_obj_get_child(field, 0)).max(4);
        for index in 3..maximum {
            let led = lvgl::lv_led_create(field);
            lvgl::lv_obj_remove_flag(led, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_CLICKABLE);
            lvgl::lv_obj_set_size(led, size, size);
            lvgl::lv_obj_set_pos(led, (index % 32) as i32 * size, (index / 32) as i32 * size);
        }
        lvgl::lv_obj_update_layout(field);
    }
    xila::task::sleep(Duration::from_millis(300)).await;
    let at_maximum = TRACKING_MEMORY_MANAGER.current_live_bytes();
    let added = at_maximum.saturating_sub(before_growth);
    let per_segment = added / (maximum - 3);
    println!(
        "host heap with a line of {maximum} segments: {} bytes above the state before the launch; {per_segment} bytes for each added segment",
        at_maximum.saturating_sub(before_launch)
    );
    // A guard against a regression, with room for the 64-bit host: the object
    // and its local style must stay below 1 KiB.
    assert!(per_segment < 1024, "{per_segment} bytes for each segment");

    let root = manager
        .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
        .await
        .unwrap();
    manager
        .with_lvgl(|lvgl| manager.send_window_close_request(lvgl, root))
        .await
        .unwrap();
    assert_eq!(handle.join().await, 0);
}
