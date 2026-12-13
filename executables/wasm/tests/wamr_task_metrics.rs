//! The `host.xila_task_metrics` import on the WAMR engine, through a launched
//! guest: `WamrEngine::call` and `WamrEngine::resume`.

#![cfg(all(
    all(feature = "engine_wamr", not(target_arch = "wasm32")),
    feature = "memory_32",
    target_os = "linux"
))]
#![allow(clippy::disallowed_types, reason = "host-only test")]

use wasm::{LaunchOptions, WamrEngine, WasmExecutable};
use xila::{executable::Standard, file_system::AccessFlags, task, virtual_file_system::File};

testing_support::instantiate_global_allocator!();

#[cfg(feature = "task_metrics")]
#[path = "support/task_metrics.rs"]
mod support;

/// Writes `source` to `path`, runs it with `guest_arguments` and returns its
/// exit code. The standard output and error of the guest go to `/output`.
async fn run(
    standard: &Standard<'static>,
    path: &str,
    source: &[u8],
    guest_arguments: &[&str],
    options: LaunchOptions,
) -> (usize, Vec<u8>) {
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    let filesystem = context.virtual_file_system;
    File::write_to_path(filesystem, task, path, source)
        .await
        .unwrap();
    File::write_to_path(filesystem, task, "/output", b"")
        .await
        .unwrap();
    let mut streams = standard.duplicate().await.unwrap();
    for stream in [&mut streams.standard_out, &mut streams.standard_error] {
        *stream = File::open(filesystem, task, "/output", AccessFlags::Write.into())
            .await
            .unwrap();
    }
    let arguments = ["--developer-mode", path, "--"]
        .iter()
        .chain(guest_arguments)
        .map(|argument| (*argument).into())
        .collect();
    let result = WasmExecutable::new(WamrEngine::DEFAULT)
        .with_options(options)
        .execute(streams, arguments, Default::default())
        .await;
    let mut output = Vec::new();
    File::read_from_path(filesystem, task, "/output", &mut output)
        .await
        .unwrap();
    (result.err().map_or(0, |code| code.get()), output)
}

/// The same calls and outputs as `tests/task_metrics.rs` checks on Wasmi, then
/// the guest API of a Rust guest.
#[cfg(feature = "task_metrics")]
#[task::test]
async fn host_call_applies_task_metrics_policy() {
    use xila::executable;

    let standard = testing::initialize(false, false).await;
    // The guest writes the start of its memory to its standard output. The host
    // rejects a buffer at offset 0, so the guest copies the bytes first.
    let source = wat::parse_str(format!(
        r#"(module
            (import "wasi_snapshot_preview1" "fd_write"
                (func $write (param i32 i32 i32 i32) (result i32)))
            (import "host" "xila_task_metrics"
                (func $metrics (param i32 i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1 1)
            (func (export "_start")
                (memory.fill (i32.const 0) (i32.const 0xaa) (i32.const 1024))
                {calls}
                (memory.copy (i32.const 4096) (i32.const 0) (i32.const 1024))
                (i32.store (i32.const 2048) (i32.const 4096))
                (i32.store (i32.const 2052) (i32.const 1024))
                (if (call $write
                    (i32.const 1) (i32.const 2048) (i32.const 1) (i32.const 2056))
                    (then unreachable))))"#,
        calls = support::calls("i32"),
    ))
    .unwrap();

    let mut executor_identifier = None;
    for grant in [false, true] {
        let options = LaunchOptions {
            allow_per_task_metrics: grant,
            ..Default::default()
        };
        let (status, output) = run(&standard, "/calls.wasm", &source, &[], options).await;
        assert_eq!((status, output.len()), (0, 1024));
        support::check(&output, grant, &mut executor_identifier);
        // Let the board limit expire.
        task::sleep(core::time::Duration::from_millis(60)).await;
    }

    // The guest checks the outputs itself. Its arguments cannot grant access.
    let binary = executable::build_crate("xila-wasm-wasm-test").unwrap();
    let binary = std::fs::read(binary).unwrap();
    let (status, output) = run(
        &standard,
        "/guest.wasm",
        &binary,
        &["--task-metrics", "--allow-per-task-metrics"],
        LaunchOptions::default(),
    )
    .await;
    assert_eq!(status, 0, "{}", String::from_utf8_lossy(&output));
}

/// Without the feature, the host does not register the import.
#[cfg(not(feature = "task_metrics"))]
#[task::test]
async fn the_import_is_absent_without_the_feature() {
    let standard = testing::initialize(false, false).await;
    let source = wat::parse_str(
        r#"(module
            (import "host" "xila_task_metrics"
                (func (param i32 i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1 1)
            (func (export "_start")))"#,
    )
    .unwrap();
    let (status, output) = run(&standard, "/absent.wasm", &source, &[], Default::default()).await;
    let output = String::from_utf8_lossy(&output);
    assert_ne!(status, 0);
    assert!(output.contains("UnlinkedImport"), "{output}");
}
