//! The modules of `examples/window` open a window and count the clicks of its
//! button. `make -C examples/window` builds them, so these tests are ignored.
#![cfg(all(
    any(feature = "engine_wasmi", feature = "engine_wamr"),
    feature = "graphics",
    not(feature = "memory_64"),
    target_os = "linux"
))]

testing_support::instantiate_global_allocator!();
#[path = "support/graphics.rs"]
mod support;

use core::time::Duration;
use std::path::Path;
use xila::{graphics::lvgl, task};

async fn count_clicks(name: &str) {
    let mut standard = testing::initialize(false, false).await;
    let manager = support::manager().await;
    let context = support::context(&standard, Some(manager));
    standard.context = context;
    let task = context.task_manager.get_current_task_identifier().await;
    let module = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/examples");
    let path = format!("/applications/executables/{name}");
    testing::load_file(
        context.virtual_file_system,
        module.join(name),
        path.as_str(),
    )
    .await
    .expect("run `make -C examples/window` first");
    #[cfg(feature = "engine_wasmi")]
    let runner = wasm::WasmExecutable::new(wasm::WasmiEngine::DEFAULT);
    #[cfg(not(feature = "engine_wasmi"))]
    let runner = wasm::WasmExecutable::new(wasm::WamrEngine::DEFAULT);
    let runner_path = "/applications/executables/wasm";
    runner.mount(context, task, runner_path).await.unwrap();
    let arguments = vec!["--developer-mode".into(), path];
    let handle = xila::executable::execute(context, runner_path, arguments, standard, None)
        .await
        .unwrap();

    let delay = Duration::from_millis(5);
    for clicks in ["0", "1", "2"] {
        let shows = |text: &[u8]| text == clicks.as_bytes();
        assert!(
            support::try_wait_label_matching(manager, 400, delay, shows).await,
            "{name} did not show {clicks}"
        );
        manager
            .with_lvgl(|lvgl| {
                let root = manager.get_window_identifier(lvgl, 0)? as *mut lvgl::lv_obj_t;
                // SAFETY: this session holds the graphics lock during each use
                // of the window and its button.
                unsafe {
                    let flow = lvgl::lv_obj_get_style_flex_flow(root, 0);
                    assert_eq!(flow, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_COLUMN);
                    let button = support::find_button(root, "Count");
                    assert!(!button.is_null());
                    let clicked = lvgl::lv_event_code_t_LV_EVENT_CLICKED;
                    lvgl::lv_obj_send_event(button, clicked, core::ptr::null_mut());
                }
                Ok(())
            })
            .await
            .unwrap();
    }
    support::close_and_join(manager, handle, 400, delay, name).await;
}

#[task::test]
#[ignore = "requires the modules of examples/window"]
async fn the_c_window_counts_clicks() {
    count_clicks("window_c.wasm").await;
}

#[task::test]
#[ignore = "requires the modules of examples/window"]
async fn the_cpp_window_counts_clicks() {
    count_clicks("window_cpp.wasm").await;
}

#[task::test]
#[ignore = "requires the modules of examples/window"]
async fn the_zig_window_counts_clicks() {
    count_clicks("window_zig.wasm").await;
}
