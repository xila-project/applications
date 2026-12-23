#![cfg(all(feature = "process-control", target_os = "linux"))]

use activity::ActivityExecutable;
use core::{ffi::CStr, ptr, time::Duration};
use embassy_time::{Duration as Timeout, with_timeout};
use wasm::{WasmExecutable, WasmiEngine};
use xila::{
    executable,
    file_system::StateFlags,
    graphics::{Manager, lvgl},
    task,
    virtual_file_system::File,
};

testing_support::instantiate_global_allocator!();

const LIMIT: Timeout = Timeout::from_secs(5);

unsafe fn find_label(
    object: *mut lvgl::lv_obj_t,
    matches: &impl Fn(&str) -> bool,
) -> *mut lvgl::lv_obj_t {
    // All callers hold the graphics lock while inspecting live objects.
    unsafe {
        if lvgl::lv_obj_get_class(object) == &lvgl::lv_label_class {
            let text = CStr::from_ptr(lvgl::lv_label_get_text(object)).to_string_lossy();
            if matches(&text) {
                return object;
            }
        }
        for index in 0..lvgl::lv_obj_get_child_count(object) {
            let child = lvgl::lv_obj_get_child(object, index as i32);
            let found = find_label(child, matches);
            if !found.is_null() {
                return found;
            }
        }
        ptr::null_mut()
    }
}

async fn wait_label(graphics: &Manager, matches: impl Fn(&str) -> bool, reason: &str) -> String {
    with_timeout(LIMIT, async {
        loop {
            let label = graphics
                .with_lvgl(|lvgl| {
                    if graphics.get_window_count(lvgl)? == 0 {
                        return Ok(None);
                    }
                    let window = graphics.get_window_identifier(lvgl, 0)? as *mut lvgl::lv_obj_t;
                    let label = unsafe { find_label(window, &matches) };
                    Ok((!label.is_null()).then(|| unsafe {
                        CStr::from_ptr(lvgl::lv_label_get_text(label))
                            .to_string_lossy()
                            .into_owned()
                    }))
                })
                .await
                .unwrap();
            if let Some(label) = label {
                return label;
            }
            task::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect(reason)
}

async fn click(graphics: &Manager, text: &str) {
    graphics
        .with_lvgl(|lvgl| unsafe {
            let window = graphics.get_window_identifier(lvgl, 0)? as *mut lvgl::lv_obj_t;
            let label = find_label(window, &|label| label == text);
            assert!(!label.is_null(), "Missing {text} control");
            let button = lvgl::lv_obj_get_parent(label);
            assert_eq!(
                lvgl::lv_obj_get_class(button),
                &lvgl::lv_button_class as *const _
            );
            assert!(!lvgl::lv_obj_has_state(
                button,
                lvgl::lv_state_t_LV_STATE_DISABLED
            ));
            lvgl::lv_obj_send_event(
                button,
                lvgl::lv_event_code_t_LV_EVENT_CLICKED,
                ptr::null_mut(),
            );
            Ok(())
        })
        .await
        .unwrap();
}

fn is_selection(text: &str) -> bool {
    text.strip_prefix('#')
        .and_then(|text| text.split_once(' '))
        .is_some_and(|(identifier, _)| identifier.parse::<usize>().is_ok())
}

#[task::test]
async fn activity_stops_the_selected_guest_and_remains_usable() {
    const ACTIVITY: &str = "/applications/executables/activity";
    const GUEST: &str = "/waiting.wasm";
    const NAME: &str = "Waiting guest";
    let standard = testing::initialize(true, false).await;
    let context = standard.context;
    let graphics = context.graphics_manager.unwrap();
    let manager = context.task_manager;
    let filesystem = context.virtual_file_system;
    let parent = manager.get_current_task_identifier().await;

    // Publish a ready marker through standard output, then wait for one minute.
    // Exit with a different status if the guest completes the wait.
    let binary = wat::parse_str(
        r#"(module
            (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
            (import "wasi_snapshot_preview1" "poll_oneoff" (func $poll (param i32 i32 i32 i32) (result i32)))
            (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
            (memory (export "memory") 1 1)
            (data (i32.const 8) "\20\00\00\00\05\00\00\00")
            (data (i32.const 32) "ready")
            (data (i32.const 64) "\00\00\00\00\00\00\00\00\00\00\00\00\00\00\00\00\01")
            (func (export "_start")
                (if (call $write (i32.const 1) (i32.const 8) (i32.const 1) (i32.const 16))
                    (then (call $exit (i32.const 8))))
                (i64.store (i32.const 88) (i64.const 60000000000))
                (drop (call $poll (i32.const 64) (i32.const 128) (i32.const 1) (i32.const 160)))
                (call $exit (i32.const 9))))"#,
    )
    .unwrap();
    File::write_to_path(filesystem, parent, GUEST, &binary)
        .await
        .unwrap();
    let (mut ready, writer) =
        File::create_unnamed_pipe(filesystem, 16, StateFlags::from_bits_truncate(0))
            .await
            .unwrap();
    let mut guest_io = standard.duplicate().await.unwrap();
    guest_io.standard_out = writer;
    let (guest, identifier) = manager
        .spawn(parent, NAME, None, move |_| async move {
            WasmExecutable::new(WasmiEngine::DEFAULT)
                .execute(
                    guest_io,
                    vec!["--developer-mode".into(), GUEST.into()],
                    Default::default(),
                )
                .await
        })
        .await
        .unwrap();
    let mut marker = [0; 5];
    let length = with_timeout(LIMIT, ready.read(&mut marker))
        .await
        .expect("Guest did not publish its ready marker")
        .unwrap();
    assert_eq!(&marker[..length], b"ready");

    executable::mount_executables!(
        context,
        filesystem,
        parent,
        &[(ACTIVITY, ActivityExecutable)]
    )
    .await
    .unwrap();
    let activity = executable::execute(context, ACTIVITY, vec![], standard, None)
        .await
        .unwrap();
    let mut selected = wait_label(
        graphics,
        |text| text == "Select a task",
        "Activity did not open",
    )
    .await;
    let expected = format!("#{identifier} {NAME}");
    for _ in 0..manager.get_task_count() {
        click(graphics, "Next task").await;
        selected = wait_label(
            graphics,
            |text| is_selection(text) && text != selected,
            "Activity did not select the next task",
        )
        .await;
        if selected == expected {
            break;
        }
    }
    assert_eq!(selected, expected);
    assert!(!guest.is_finished(), "Guest exited before Stop");
    click(graphics, "Stop").await;
    let result = with_timeout(LIMIT, guest.join())
        .await
        .expect("Activity did not stop the guest");
    assert_eq!(result.unwrap_err().get(), 1);
    let exited = format!("Task {identifier} exited");
    wait_label(
        graphics,
        |text| text == exited,
        "Activity did not show the exit",
    )
    .await;

    click(graphics, "Next task").await;
    wait_label(graphics, is_selection, "Activity stopped responding").await;
    graphics
        .with_lvgl(|lvgl| {
            let window = graphics.get_window_identifier(lvgl, 0)?;
            graphics.send_window_close_request(lvgl, window)
        })
        .await
        .unwrap();
    assert_eq!(with_timeout(LIMIT, activity.join()).await.unwrap(), 0);
}
