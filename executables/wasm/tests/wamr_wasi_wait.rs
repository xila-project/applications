//! WASI calls that wait, run through the WAMR engine as a launched guest:
//! `WamrEngine::call` and `WamrEngine::resume`, which complete the pending
//! operation and give its errno to the guest.

#![cfg(all(
    all(feature = "engine_wamr", not(target_arch = "wasm32")),
    feature = "memory_32",
    target_os = "linux"
))]

use core::time::Duration;
use portable_atomic_util::Arc;
use wasm::{ExecutionControl, WamrEngine, WasmExecutable};
use xila::{executable::Standard, task, virtual_file_system::File};

testing_support::instantiate_global_allocator!();

/// `ENOENT`, the errno of a path operation on a missing entry.
const NO_ENTRY: i32 = 44;

/// The imports and data of the test guests. The guest memory holds the name
/// of a missing entry at 256 and a relative clock subscription of one
/// millisecond at 512, with its timeout at 536. Descriptor 3 is the root
/// directory.
const PRELUDE: &str = r#"
    (import "wasi_snapshot_preview1" "sched_yield" (func $yield (result i32)))
    (import "wasi_snapshot_preview1" "poll_oneoff" (func $poll (param i32 i32 i32 i32) (result i32)))
    (import "wasi_snapshot_preview1" "path_remove_directory" (func $remove (param i32 i32 i32) (result i32)))
    (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
    (memory 1 1)
    (data (i32.const 256) "missing-entry")
    (data (i32.const 512) "\00\00\00\00\00\00\00\00\00\00\00\00\00\00\00\00\01\00\00\00\00\00\00\00\40\42\0f\00\00\00\00\00")
    (func $missing (result i32) (call $remove (i32.const 3) (i32.const 256) (i32.const 13)))
"#;

async fn write_guest(standard: &Standard<'static>, path: &str, body: &str) {
    let source = wat::parse_str(format!("(module {PRELUDE} {body})")).unwrap();
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    File::write_to_path(context.virtual_file_system, task, path, &source)
        .await
        .unwrap();
}

/// Runs the guest at `path` and returns its exit code. A guest that ends
/// without `proc_exit` returns zero.
async fn run(standard: &Standard<'static>, path: &str, control: Arc<ExecutionControl>) -> usize {
    let result = embassy_time::with_timeout(
        embassy_time::Duration::from_secs(5),
        WasmExecutable::new(WamrEngine::DEFAULT).execute(
            standard.duplicate().await.unwrap(),
            vec!["--developer-mode".into(), path.into()],
            control,
        ),
    )
    .await
    .expect("the guest did not end");
    result.err().map_or(0, |code| code.get())
}

/// Two waiting calls in a row, a waiting call in a loop with the budget
/// between them, and a waiting call through `call_indirect`. Each waiting
/// call must return its own errno, not the placeholder of the import.
#[task::test]
async fn waiting_calls_return_their_errno_in_a_row_in_a_loop_and_indirectly() {
    let standard = testing::initialize(false, false).await;
    let path = "/waits.wasm";
    write_guest(
        &standard,
        path,
        &format!(
            r#"
        (type $returns (func (result i32)))
        (table 2 2 funcref)
        (elem (i32.const 0) $missing $yield)
        (func (export "_start") (local $sum i32) (local $round i32) (local $spin i32)
            (local.set $sum (i32.add (call $missing) (call $missing)))
            (loop $rounds
                (local.set $sum (i32.add (local.get $sum) (call $missing)))
                ;; One clock event, errno 0.
                (local.set $sum (i32.add (local.get $sum)
                    (call $poll (i32.const 512) (i32.const 64) (i32.const 1) (i32.const 128))))
                (local.set $sum (i32.add (local.get $sum)
                    (i32.sub (i32.load (i32.const 128)) (i32.const 1))))
                (local.set $sum (i32.add (local.get $sum) (call $yield)))
                ;; Enough instructions for the budget to suspend the guest.
                (local.set $spin (i32.const 0))
                (loop $busy
                    (local.set $spin (i32.add (local.get $spin) (i32.const 1)))
                    (br_if $busy (i32.lt_u (local.get $spin) (i32.const 100000))))
                (local.set $round (i32.add (local.get $round) (i32.const 1)))
                (br_if $rounds (i32.lt_u (local.get $round) (i32.const 3))))
            (local.set $sum (i32.add (local.get $sum)
                (call_indirect (type $returns) (i32.const 0))))
            (local.set $sum (i32.add (local.get $sum)
                (call_indirect (type $returns) (i32.const 1))))
            (if (i32.eq (local.get $sum) (i32.const {expected}))
                (then (call $exit (i32.const 77))))
            (call $exit (i32.and (local.get $sum) (i32.const 255))))"#,
            expected = 6 * NO_ENTRY,
        ),
    )
    .await;

    assert_eq!(
        run(&standard, path, Arc::new(ExecutionControl::new())).await,
        77
    );
}

/// A stop request ends a guest that waits in `poll_oneoff`.
#[task::test]
async fn a_stop_request_ends_a_waiting_guest() {
    let standard = testing::initialize(false, false).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    let spawner = context.task_manager.get_spawner(task).unwrap();
    let path = "/stop.wasm";
    // One minute: 60_000_000_000 nanoseconds.
    write_guest(
        &standard,
        path,
        r#"(func (export "_start")
            (i64.store (i32.const 536) (i64.const 60000000000))
            (drop (call $poll (i32.const 512) (i32.const 64) (i32.const 1) (i32.const 128)))
            (call $exit (i32.const 9)))"#,
    )
    .await;

    let control = Arc::new(ExecutionControl::new());
    let signal = control.clone();
    let (sender, _) = context
        .task_manager
        .spawn(task, "Stop test", Some(spawner), move |_| async move {
            task::sleep(Duration::from_millis(100)).await;
            signal.request_stop();
        })
        .await
        .unwrap();
    let start = std::time::Instant::now();
    assert_eq!(run(&standard, path, control).await, 1);
    assert!(start.elapsed() < Duration::from_secs(5));
    sender.join().await;
}

/// The host drops a guest while it waits. Another guest then runs normally.
#[task::test]
async fn a_guest_dropped_while_it_waits_leaves_the_engine_usable() {
    let standard = testing::initialize(false, false).await;
    let waiting = "/dropped.wasm";
    write_guest(
        &standard,
        waiting,
        r#"(func (export "_start")
            (i64.store (i32.const 536) (i64.const 60000000000))
            (drop (call $poll (i32.const 512) (i32.const 64) (i32.const 1) (i32.const 128))))"#,
    )
    .await;
    let after = "/after.wasm";
    write_guest(
        &standard,
        after,
        &format!(
            r#"(func (export "_start")
            (call $exit (i32.sub (call $missing) (i32.const {NO_ENTRY}))))"#
        ),
    )
    .await;

    for _ in 0..2 {
        let timeout = embassy_time::with_timeout(
            embassy_time::Duration::from_millis(100),
            WasmExecutable::new(WamrEngine::DEFAULT).execute(
                standard.duplicate().await.unwrap(),
                vec!["--developer-mode".into(), waiting.into()],
                Arc::new(ExecutionControl::new()),
            ),
        )
        .await;
        assert!(timeout.is_err(), "the guest ended during its wait");
    }
    assert_eq!(
        run(&standard, after, Arc::new(ExecutionControl::new())).await,
        0
    );
}
