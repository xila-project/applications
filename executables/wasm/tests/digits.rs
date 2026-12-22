#![cfg(all(
    feature = "engine_wasmi",
    feature = "graphics",
    feature = "memory_32",
    not(feature = "memory_64")
))]
//! Runs the Digits guest without a neural network loader and checks its
//! layout in a portrait window: the drawing area uses a theme palette color
//! and the aspect ratio of the drawing, and no label repeats the application
//! name.
#[path = "support/applications.rs"]
mod applications;
#[path = "support/localization.rs"]
mod localization;
#[path = "support/graphics.rs"]
mod support;

testing_support::instantiate_global_allocator!();

use core::{ffi::CStr, time::Duration};
use xila::{
    executable::{self, Standard},
    graphics::{Manager, lvgl},
    task,
};

type Object = *mut lvgl::lv_obj_t;

const EXECUTABLE: &str = "/applications/executables/digits";
/// The `card` color of the zinc dark theme palette.
const CARD: u32 = 0x18181b;

fn text(key: &str) -> String {
    localization::text("digits", key)
}

/// Texts of every label below `root`.
unsafe fn labels(root: Object, found: &mut Vec<String>) {
    unsafe {
        if lvgl::lv_obj_has_class(root, &lvgl::lv_label_class) {
            found.push(
                CStr::from_ptr(lvgl::lv_label_get_text(root))
                    .to_string_lossy()
                    .into(),
            );
        }
        for index in 0..lvgl::lv_obj_get_child_count(root) as i32 {
            labels(lvgl::lv_obj_get_child(root, index), found);
        }
    }
}

/// Waits until a label shows `expected`, then returns every label text and
/// the background color, the width and the height of the drawing area.
async fn wait_for(manager: &Manager, expected: &str) -> (Vec<String>, u32, (i32, i32)) {
    for _ in 0..400 {
        let state = manager
            .with_lvgl(|access| {
                let Ok(window) = manager.get_window_identifier(access, 0) else {
                    return Ok(None);
                };
                let window = window as Object;
                let mut found = Vec::new();
                unsafe {
                    lvgl::lv_obj_update_layout(window);
                    labels(window, &mut found);
                    if !found.iter().any(|label| label == expected) {
                        return Ok(None);
                    }
                    // The window holds the action bar, then the body with
                    // the drawing area first.
                    let body = lvgl::lv_obj_get_child(window, 1);
                    let canvas = lvgl::lv_obj_get_child(body, 0);
                    let color = lvgl::lv_color_to_u32(lvgl::lv_obj_get_style_bg_color(canvas, 0));
                    let size = (
                        lvgl::lv_obj_get_width(canvas),
                        lvgl::lv_obj_get_height(canvas),
                    );
                    Ok(Some((found, color & 0x00ff_ffff, size)))
                }
            })
            .await
            .unwrap();
        if let Some(state) = state {
            return state;
        }
        task::sleep(Duration::from_millis(5)).await;
    }
    panic!("Digits did not show {expected:?}");
}

async fn launch(standard: Standard<'static>) -> xila::task::JoinHandle<isize> {
    executable::execute(
        standard.context,
        "/applications/executables/wasm",
        vec!["--developer-mode".into(), EXECUTABLE.into()],
        standard,
        None,
    )
    .await
    .unwrap()
}

#[task::test]
async fn shows_the_drawing_area_and_the_status_without_a_title() {
    let mut standard = testing::initialize(false, false).await;
    let manager = support::manager().await;
    standard.context = support::context(&standard, Some(manager));
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    let vfs = context.virtual_file_system;
    let binary = applications::build("xila-digits").unwrap();
    testing::load_file(vfs, binary, EXECUTABLE).await.unwrap();
    wasm::WasmExecutable::new(wasm::WasmiEngine::DEFAULT)
        .mount(context, task, "/applications/executables/wasm")
        .await
        .unwrap();

    // The size of the demonstration in a phone browser.
    manager
        .lock_function_sync(|| {
            // SAFETY: the manager owns the display and the lock covers resize.
            unsafe { lvgl::lv_display_set_resolution(lvgl::lv_display_get_default(), 390, 739) };
            Ok(())
        })
        .unwrap();
    let guest = launch(standard.duplicate().await.unwrap()).await;
    let (shown, background, (width, height)) =
        wait_for(manager, &text("errors.loader_missing")).await;
    assert_eq!(background, CARD, "drawing background {background:06x}");
    // A stroke beside the scaled drawing leaves no ink.
    let unused = width * 100 - height * 160;
    assert!(
        width > 300 && (0..160).contains(&unused),
        "the drawing does not fill its area of {width} by {height} pixels"
    );
    assert!(
        !shown.iter().any(|label| label == "Digits"),
        "a label repeats the application name: {shown:?}"
    );

    manager
        .with_lvgl(|access| {
            let window = manager.get_window_identifier(access, 0)?;
            manager.send_window_close_request(access, window)
        })
        .await
        .unwrap();
    for _ in 0..400 {
        if guest.is_finished() {
            break;
        }
        task::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(guest.join().await, 0);
}
