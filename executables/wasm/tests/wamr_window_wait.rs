#![cfg(all(
    all(feature = "engine_wamr", not(target_arch = "wasm32")),
    feature = "graphics",
    target_os = "linux"
))]

#[path = "support/graphics.rs"]
mod support;

use core::{future::Future, pin::pin, task::Poll, time::Duration};
use portable_atomic_util::Arc;
use wasm::{
    ExecutionControl, WamrEngine, WasmExecutable,
    graphics::{Function, GraphicsError},
};
use xila::{
    graphics::{Manager, lvgl},
    task::{self, signal::Signal},
    virtual_file_system::File,
};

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
                (then (call $exit (i32.const 8))))
            (loop $drain
                (br_if $drain (i32.eqz
                    (call $call (i32.const {pop}) (i32.load (i32.const 16)) (i32.const 1)
                        (i32.const 64) (i32.const 40) (i32.const 32) (i32.const 0) (i32.const 0)
                        (i32.const 5) (i32.const 0)))))
            (if (i32.ne (call $wait (i32.const 5)) (i32.const {end}))
                (then (call $exit (i32.const 9))))
            (call $exit (i32.add (i32.const 20) (call $wait (i32.const -1))))))"#,
        create = Function::WindowCreate.id(),
        pop = Function::WindowPopEvent.id(),
        wait = Function::WindowWaitEvent.id(),
        end = GraphicsError::End as i32,
    ))
    .unwrap();

    let path = "/wait.wasm";
    File::write_to_path(context.virtual_file_system, task, path, &source)
        .await
        .unwrap();
    let arguments = vec!["--developer-mode".into(), path.into()];

    let task_manager = context.task_manager;
    for (action, expected) in [
        ("notify", 20),
        ("stop", 1),
        ("terminate", 1),
        ("delete", 20 + GraphicsError::InvalidHandle as usize),
    ] {
        let control = Arc::new(ExecutionControl::new());
        let signal = control.clone();
        let (sender, _) = task_manager
            .spawn(
                task,
                "Window wait test",
                Some(spawner),
                move |_| async move {
                    // Let the guest complete its timed wait and reach its indefinite wait.
                    task::sleep(Duration::from_millis(150)).await;
                    match action {
                        "stop" => signal.request_stop(),
                        "terminate" => task_manager.send_signal(task, Signal::Termination).unwrap(),
                        _ => manager
                            .with_lvgl(|access| {
                                let window = manager.get_window_identifier(access, 0)?;
                                if action == "delete" {
                                    // The graphics lock keeps this window live until deletion.
                                    unsafe { lvgl::lv_obj_delete(window as *mut _) };
                                    Ok(())
                                } else {
                                    manager.send_window_close_request(access, window)
                                }
                            })
                            .await
                            .unwrap(),
                    }
                },
            )
            .await
            .unwrap();

        let result = embassy_time::with_timeout(
            embassy_time::Duration::from_secs(3),
            WasmExecutable::new(WamrEngine::DEFAULT).execute(
                standard.duplicate().await.unwrap(),
                arguments.clone(),
                control,
            ),
        )
        .await
        .expect("guest did not resume");
        assert_eq!(result.unwrap_err().get(), expected, "{action}");
        sender.join().await;
        if action == "terminate" {
            assert_eq!(
                task_manager.pop_signal(task).unwrap(),
                Some(Signal::Termination)
            );
        }
    }
}

#[task::test]
async fn retry_abi_completes_contended_call_once() {
    let mut standard = testing::initialize(false, false).await;
    let manager = support::manager().await;
    let context = support::context(&standard, Some(manager));
    standard.context = context;
    let task = context.task_manager.get_current_task_identifier().await;
    let path = "/lock.wasm";

    for (result_address, expected) in [(16, 0), (32, GraphicsError::InvalidValue as i32)] {
        let source = wat::parse_str(format!(
            r#"(module
            (import "host" "xila_graphics_call_retry" (func $call (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32) (result i32)))
            (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
            (memory 512 1024 (pagesize 1))
            (func $create (param $result i32) (result i32)
                (call $call (i32.const {create}) (i32.const 0) (i32.const 0) (i32.const 0)
                    (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 0)
                    (local.get $result)))
            (func (export "_start")
                (if (i32.ne (call $create (i32.const 16)) (i32.const -1))
                    (then (call $exit (i32.const 8))))
                ;; The parked call completed before the retry: keep its handle.
                (i32.store (i32.const 48) (i32.load (i32.const 16)))
                (if (i32.ne (call $create (i32.const {result_address})) (i32.const {expected}))
                    (then (call $exit (i32.const 9))))
                (if (i32.or (i32.eqz (i32.load (i32.const 16))) (i32.load (i32.const 32)))
                    (then (call $exit (i32.const 10))))
                ;; A retry that ran the call again would create a second window.
                (if (i32.ne (i32.load (i32.const 16)) (i32.load (i32.const 48)))
                    (then (call $exit (i32.const 11))))
                (call $exit (i32.const 20))))"#,
            create = Function::WindowCreate.id(),
        ))
        .unwrap();
        File::write_to_path(context.virtual_file_system, task, path, &source)
            .await
            .unwrap();

        let mut guest = pin!(WasmExecutable::new(WamrEngine::DEFAULT).execute(
            standard.duplicate().await.unwrap(),
            vec!["--developer-mode".into(), path.into()],
            Arc::new(ExecutionControl::new()),
        ));
        core::future::poll_fn(|context| {
            let _guard = manager.try_lock().expect("graphics lock is free");
            assert!(guest.as_mut().poll(context).is_pending());
            Poll::Ready(())
        })
        .await;
        let result = embassy_time::with_timeout(embassy_time::Duration::from_secs(3), guest)
            .await
            .expect("guest did not resume after releasing the graphics lock");
        assert_eq!(result.unwrap_err().get(), 20);
    }
}

#[task::test]
async fn retry_abi_stops_window_wait_parked_on_busy_lock() {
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
                (then (call $exit (i32.const 8))))
            (loop $drain
                (br_if $drain (i32.eqz
                    (call $call (i32.const {pop}) (i32.load (i32.const 16)) (i32.const 1)
                        (i32.const 64) (i32.const 40) (i32.const 32) (i32.const 0) (i32.const 0)
                        (i32.const 5) (i32.const 0)))))
            (drop (call $wait (i32.const 5)))
            (call $exit (i32.add (i32.const 20) (call $wait (i32.const -1))))))"#,
        create = Function::WindowCreate.id(),
        pop = Function::WindowPopEvent.id(),
        wait = Function::WindowWaitEvent.id(),
    ))
    .unwrap();
    let path = "/busy_wait.wasm";
    File::write_to_path(context.virtual_file_system, task, path, &source)
        .await
        .unwrap();

    let control = Arc::new(ExecutionControl::new());
    let signal = control.clone();
    let (sender, _) = context
        .task_manager
        .spawn(
            task,
            "Busy lock stop test",
            Some(spawner),
            move |_| async move {
                // The guest creates its window with the lock free, then every later
                // poll holds the lock, so its window waits park on the busy lock.
                task::sleep(Duration::from_millis(150)).await;
                signal.request_stop();
            },
        )
        .await
        .unwrap();

    let mut guest = pin!(WasmExecutable::new(WamrEngine::DEFAULT).execute(
        standard.duplicate().await.unwrap(),
        vec!["--developer-mode".into(), path.into()],
        control,
    ));
    let mut first = true;
    let result = embassy_time::with_timeout(
        embassy_time::Duration::from_secs(3),
        core::future::poll_fn(|context| {
            if core::mem::take(&mut first) {
                return guest.as_mut().poll(context);
            }
            let _guard = manager.try_lock().expect("graphics lock is free");
            guest.as_mut().poll(context)
        }),
    )
    .await
    .expect("stop did not end a guest parked on the busy graphics lock");
    assert_eq!(result.unwrap_err().get(), 1);
    sender.join().await;
}

#[task::test]
async fn two_guests_run_and_end_independently() {
    let mut standard = testing::initialize(false, false).await;
    let manager = support::manager().await;
    let context = support::context(&standard, Some(manager));
    standard.context = context;
    let task = context.task_manager.get_current_task_identifier().await;
    let spawner = context.task_manager.get_spawner(task).unwrap();

    // Create a window, wait for its first close request and exit.
    let source = wat::parse_str(format!(
        r#"(module
        (import "host" "xila_graphics_call_retry" (func $call (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32) (result i32)))
        (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
        (memory 512 1024 (pagesize 1))
        (func (export "_start") (local $status i32)
            (if (call $call (i32.const {create}) (i32.const 0) (i32.const 0) (i32.const 0)
                     (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 16))
                (then (call $exit (i32.const 8))))
            (loop $drain
                (br_if $drain (i32.eqz
                    (call $call (i32.const {pop}) (i32.load (i32.const 16)) (i32.const 1)
                        (i32.const 64) (i32.const 40) (i32.const 32) (i32.const 0) (i32.const 0)
                        (i32.const 5) (i32.const 0)))))
            (loop $retry
                (local.set $status
                    (call $call (i32.const {wait}) (i32.load (i32.const 16)) (i32.const -1)
                        (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 0)
                        (i32.const 2) (i32.const 0)))
                (br_if $retry (i32.eq (local.get $status) (i32.const -1))))
            (call $exit (i32.add (i32.const 20) (local.get $status)))))"#,
        create = Function::WindowCreate.id(),
        pop = Function::WindowPopEvent.id(),
        wait = Function::WindowWaitEvent.id(),
    ))
    .unwrap();
    let path = "/two_guests.wasm";
    File::write_to_path(context.virtual_file_system, task, path, &source)
        .await
        .unwrap();

    let mut guests = Vec::new();
    for _ in 0..2 {
        let control = Arc::new(ExecutionControl::new());
        let guest_control = control.clone();
        let guest_standard = standard.duplicate().await.unwrap();
        let (handle, _) = context
            .task_manager
            .spawn(task, "Concurrent guest", Some(spawner), move |_| {
                WasmExecutable::new(WamrEngine::DEFAULT).execute(
                    guest_standard,
                    vec!["--developer-mode".into(), path.into()],
                    guest_control,
                )
            })
            .await
            .unwrap();
        guests.push((handle, control));
        // Window order follows guest order.
        wait_for_window_count(manager, guests.len()).await;
    }
    let (second, _) = guests.pop().unwrap();
    let (first, first_control) = guests.pop().unwrap();

    // Stop the first guest while the second one still runs.
    first_control.request_stop();
    let result = embassy_time::with_timeout(embassy_time::Duration::from_secs(3), first.join())
        .await
        .expect("first guest did not stop");
    assert_eq!(result.unwrap_err().get(), 1);
    wait_for_window_count(manager, 1).await;

    // The second guest resumes and calls an import after the first one ended.
    manager
        .with_lvgl(|access| {
            let window = manager.get_window_identifier(access, 0)?;
            manager.send_window_close_request(access, window)
        })
        .await
        .unwrap();
    let result = embassy_time::with_timeout(embassy_time::Duration::from_secs(3), second.join())
        .await
        .expect("second guest did not resume");
    assert_eq!(result.unwrap_err().get(), 20);
}

async fn wait_for_window_count(manager: &Manager, expected: usize) {
    for _ in 0..600 {
        let count = manager
            .with_lvgl(|access| manager.get_window_count(access))
            .await
            .unwrap();
        if count == expected {
            return;
        }
        task::sleep(Duration::from_millis(5)).await;
    }
    panic!("window count did not reach {expected}");
}
