#![cfg(all(
    feature = "engine_wasmi",
    feature = "graphics",
    feature = "memory_32",
    not(feature = "memory_64")
))]
//! Runs the Hardware Lab guest against two mock GPIO lines mounted at
//! `/devices/gpio`: `pin0` supports every option and `pin1` is an input only.
#[path = "support/applications.rs"]
mod applications;
#[path = "support/localization.rs"]
mod localization;
#[path = "support/graphics.rs"]
mod support;

testing_support::instantiate_global_allocator!();

use core::{ffi::CStr, time::Duration};
use drivers_peripherals::{DeviceClass, gpio::GpioHandle};
use peripherals::gpio::{
    GpioController, GpioMock, InputConfig, LineCapabilities, LineId, PinState,
};
use xila::{
    executable::{self, Standard},
    graphics::{Manager, lvgl},
    task,
};

type Object = *mut lvgl::lv_obj_t;

const EXECUTABLE: &str = "/applications/executables/hardware_lab";

static CONTROLLER: GpioMock<2> = GpioMock::new([
    LineCapabilities {
        input: true,
        output: true,
        pull_up: true,
        pull_down: true,
        open_drain: true,
    },
    LineCapabilities {
        input: true,
        output: false,
        pull_up: false,
        pull_down: false,
        open_drain: false,
    },
]);

fn text(key: &str) -> String {
    localization::text("hardware_lab", key)
}

unsafe fn find(root: Object, matches: &impl Fn(Object) -> bool) -> Option<Object> {
    unsafe {
        if matches(root) {
            return Some(root);
        }
        (0..lvgl::lv_obj_get_child_count(root) as i32)
            .find_map(|index| find(lvgl::lv_obj_get_child(root, index), matches))
    }
}

unsafe fn find_label(root: Object, expected: &str) -> Option<Object> {
    unsafe {
        find(root, &|object| {
            lvgl::lv_obj_has_class(object, &lvgl::lv_label_class)
                && CStr::from_ptr(lvgl::lv_label_get_text(object)).to_bytes() == expected.as_bytes()
        })
    }
}

/// The drop-down lists in creation order: line, mode, pull and drive.
unsafe fn dropdowns(root: Object, found: &mut Vec<Object>) {
    unsafe {
        if lvgl::lv_obj_has_class(root, &lvgl::lv_dropdown_class) {
            found.push(root);
        }
        for index in 0..lvgl::lv_obj_get_child_count(root) as i32 {
            dropdowns(lvgl::lv_obj_get_child(root, index), found);
        }
    }
}

/// Texts of every label, for the failure message.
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

async fn wait_for<T>(manager: &Manager, inspect: impl Fn(Object) -> Option<T>) -> T {
    for _ in 0..400 {
        if let Some(result) = manager
            .with_lvgl(|access| {
                let Ok(window) = manager.get_window_identifier(access, 0) else {
                    return Ok(None);
                };
                let window = window as Object;
                unsafe { lvgl::lv_obj_update_layout(window) };
                Ok(inspect(window))
            })
            .await
            .unwrap()
        {
            return result;
        }
        task::sleep(Duration::from_millis(5)).await;
    }
    let shown = manager
        .with_lvgl(|access| {
            let mut found = Vec::new();
            if let Ok(window) = manager.get_window_identifier(access, 0) {
                unsafe { labels(window as Object, &mut found) };
            }
            Ok(found)
        })
        .await
        .unwrap();
    panic!("Hardware Lab did not reach the expected state; labels: {shown:?}");
}

async fn shows(manager: &Manager, key: &str) {
    let expected = text(key);
    wait_for(manager, |root| unsafe { find_label(root, &expected) }).await;
}

/// Sends `code` to an object that `select` finds, as a touch or a choice would.
async fn send(manager: &Manager, code: lvgl::lv_event_code_t, select: impl Fn(Object) -> Object) {
    let root = manager
        .with_lvgl(|access| manager.get_window_identifier(access, 0))
        .await
        .unwrap() as Object;
    let _lock = manager.synchronous_lock();
    unsafe { lvgl::lv_obj_send_event(select(root), code, core::ptr::null_mut()) };
}

async fn click(manager: &Manager, key: &str) {
    let caption = text(key);
    send(
        manager,
        lvgl::lv_event_code_t_LV_EVENT_CLICKED,
        |root| unsafe {
            lvgl::lv_obj_get_parent(find_label(root, &caption).expect("no such button"))
        },
    )
    .await;
    task::sleep(Duration::from_millis(50)).await;
}

/// Selects entry `index` of drop-down list `list` (0 is the line list).
async fn choose(manager: &Manager, list: usize, index: u32) {
    send(
        manager,
        lvgl::lv_event_code_t_LV_EVENT_VALUE_CHANGED,
        |root| unsafe {
            let mut found = Vec::new();
            dropdowns(root, &mut found);
            lvgl::lv_dropdown_set_selected(found[list], index);
            found[list]
        },
    )
    .await;
    task::sleep(Duration::from_millis(50)).await;
}

/// Waits until entry `index` of drop-down list `list` is selected.
async fn selects(manager: &Manager, list: usize, index: u32) {
    wait_for(manager, |root| unsafe {
        let mut found = Vec::new();
        dropdowns(root, &mut found);
        (lvgl::lv_dropdown_get_selected(found[list]) == index).then_some(())
    })
    .await;
}

/// Waits until the mode list offers `count` entries and the drive list is
/// `hidden` or shown.
async fn shows_lists(manager: &Manager, count: u32, hidden: bool) {
    wait_for(manager, |root| unsafe {
        let mut found = Vec::new();
        dropdowns(root, &mut found);
        (lvgl::lv_dropdown_get_option_count(found[1]) == count
            && lvgl::lv_obj_has_flag(found[3], lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN) == hidden)
            .then_some(())
    })
    .await;
}

/// Whether the level line shows a high output. The guest reads the level from
/// the line at each blink step.
async fn output_is_high(manager: &Manager) -> bool {
    let (high, low) = (text("level.output_high"), text("level.output_low"));
    wait_for(manager, |root| unsafe {
        match (find_label(root, &high), find_label(root, &low)) {
            (Some(_), None) => Some(true),
            (None, Some(_)) => Some(false),
            _ => None,
        }
    })
    .await
}

fn line_is_free(line: u16) -> bool {
    // The handle drops at once and releases the line again.
    CONTROLLER
        .request_input(LineId::new(line), InputConfig::default())
        .is_ok()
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
async fn configures_drives_reads_and_releases_lines_through_device_nodes() {
    let mut standard = testing::initialize(false, false).await;
    let manager = support::manager().await;
    standard.context = support::context(&standard, Some(manager));
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    let vfs = context.virtual_file_system;
    for (name, line) in [("pin0", 0), ("pin1", 1)] {
        GpioHandle::new(&CONTROLLER, LineId::new(line))
            .mount(vfs, task, name)
            .await
            .unwrap();
    }
    let binary = applications::build("xila-hardware-lab").unwrap();
    testing::load_file(vfs, binary, EXECUTABLE).await.unwrap();
    wasm::WasmExecutable::new(wasm::WasmiEngine::DEFAULT)
        .mount(context, task, "/applications/executables/wasm")
        .await
        .unwrap();

    let guest = launch(standard.duplicate().await.unwrap()).await;
    shows(manager, "status.ready").await;
    shows(manager, "level.free").await;
    // The input mode needs no output stage.
    shows_lists(manager, 3, true).await;

    // An output needs a second Apply; the first one changes nothing.
    choose(manager, 1, 2).await;
    shows_lists(manager, 3, false).await;
    click(manager, "actions.apply").await;
    shows(manager, "status.confirm_output").await;
    shows(manager, "level.free").await;
    assert!(line_is_free(0));
    click(manager, "actions.apply").await;
    shows(manager, "status.configured").await;
    shows(manager, "level.output_high").await;
    // Selecting another line and coming back shows the configuration again:
    // the output mode (entry 2), its drive list and its controls.
    choose(manager, 0, 1).await;
    shows(manager, "level.free").await;
    shows_lists(manager, 1, true).await;
    choose(manager, 0, 0).await;
    shows(manager, "level.output_high").await;
    shows_lists(manager, 3, false).await;
    selects(manager, 1, 2).await;
    click(manager, "actions.toggle").await;
    shows(manager, "level.output_low").await;

    // The blink inverts the output every half period until Stop cancels it.
    click(manager, "actions.blink").await;
    shows(manager, "actions.stop").await;
    shows(manager, "level.output_high").await;
    shows(manager, "level.output_low").await;
    click(manager, "actions.stop").await;
    shows(manager, "actions.blink").await;
    // After Stop, the output keeps its level for more than a half period.
    let stopped = output_is_high(manager).await;
    task::sleep(Duration::from_millis(600)).await;
    assert_eq!(output_is_high(manager).await, stopped);

    // Selecting another line stops a running blink.
    click(manager, "actions.blink").await;
    shows(manager, "actions.stop").await;
    choose(manager, 0, 1).await;
    shows(manager, "level.free").await;
    choose(manager, 0, 0).await;
    shows(manager, "actions.blink").await;
    let stopped = output_is_high(manager).await;
    task::sleep(Duration::from_millis(600)).await;
    assert_eq!(output_is_high(manager).await, stopped);

    // The input-only line offers no output and follows its physical level.
    choose(manager, 0, 1).await;
    shows(manager, "level.free").await;
    shows_lists(manager, 1, true).await;
    click(manager, "actions.apply").await;
    shows(manager, "level.input_low").await;
    CONTROLLER
        .set_input_level(LineId::new(1), PinState::High)
        .unwrap();
    shows(manager, "level.input_high").await;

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
    // Closing released both lines: the controller gives them out again.
    assert!(line_is_free(0) && line_is_free(1));
}
