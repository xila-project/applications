#![cfg(all(feature = "wamr_host", feature = "graphics", target_os = "linux"))]

#[path = "support/graphics.rs"]
mod support;

use core::time::Duration;
use portable_atomic_util::Arc;
use wasm::{ExecutionControl, execute_with_control, graphics::Function};
use xila::{task, virtual_file_system::File};

testing_support::instantiate_global_allocator!();

#[task::test]
async fn retry_abi_handles_window_event_timeout_and_stop() {
    let mut standard = testing::initialize(false, false).await;
    let manager = support::manager().await;
    let context = support::context(&standard, Some(manager));
    standard.context = context;
    let task = context.task_manager.get_current_task_identifier().await;
    let spawner = context.task_manager.get_spawner(task).unwrap();

    let source = wat::parse_str(format!(
        r#"(module
        (import "host" "xila_graphics_call_retry" (func $call (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32) (result i32)))
        (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
        (memory 512 1024 (pagesize 1))
        (func $wait (param $timeout i32) (result i32) (local $status i32)
            (loop $retry
                (local.set $status
                    (call $call (i32.const {wait}) (i32.load (i32.const 16)) (local.get $timeout)
                        (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 0)
                        (i32.const 2) (i32.const 0)))
                (br_if $retry (i32.eq (local.get $status) (i32.const -1))))
            (local.get $status))
        (func (export "_start")
            (if (call $call (i32.const {create}) (i32.const 0) (i32.const 0) (i32.const 0)
                     (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 16))
                (then unreachable))
            (loop $drain
                (br_if $drain (i32.eqz
                    (call $call (i32.const {pop}) (i32.load (i32.const 16)) (i32.const 1)
                        (i32.const 64) (i32.const 40) (i32.const 32) (i32.const 0) (i32.const 0)
                        (i32.const 5) (i32.const 0)))))
            (if (i32.ne (call $wait (i32.const 5)) (i32.const 10)) (then unreachable))
            (if (call $wait (i32.const -1)) (then unreachable))
            (call $exit (i32.const 7))))"#,
        create = Function::WindowCreate.id(),
        pop = Function::WindowPopEvent.id(),
        wait = Function::WindowWaitEvent.id(),
    ))
    .unwrap();

    let path = "/wait.wasm";
    File::write_to_path(context.virtual_file_system, task, path, &source)
        .await
        .unwrap();
    let arguments = vec!["--developer-mode".into(), path.into()];

    for stops in [false, true] {
        let control = Arc::new(ExecutionControl::new());
        let signal = control.clone();
        let (sender, _) = context
            .task_manager
            .spawn(
                task,
                "Window wait test",
                Some(spawner),
                move |_| async move {
                    // Let the guest complete its timed wait and reach its indefinite wait.
                    task::sleep(Duration::from_millis(150)).await;
                    if stops {
                        signal.request_stop();
                    } else {
                        manager
                            .with_lvgl(|access| {
                                let window = manager.get_window_identifier(access, 0)?;
                                manager.send_window_close_request(access, window)
                            })
                            .await
                            .unwrap();
                    }
                },
            )
            .await
            .unwrap();

        let result = embassy_time::with_timeout(
            embassy_time::Duration::from_secs(3),
            execute_with_control(
                standard.duplicate().await.unwrap(),
                arguments.clone(),
                control,
            ),
        )
        .await
        .expect("guest did not resume");
        assert_eq!(result.unwrap_err().get(), if stops { 1 } else { 7 });
        sender.join().await;
    }
}
