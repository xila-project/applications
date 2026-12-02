#![cfg(all(feature = "host", any(target_os = "linux", target_os = "macos")))]
#![allow(clippy::disallowed_types, reason = "host-only test")]
testing_support::instantiate_global_allocator!();

use std::num::NonZeroU32;

use wasm::{GlobalStore, WasiContext, add_task_metrics_to_linker, execution::run};
use wasmi::{Config, Engine, Linker, Module, Store};
use xila::task;

/// A guest that calls the import with raw offsets in 32-bit or 64-bit memory.
/// The test dependencies enable `xila/task_metrics`.
#[task::test]
async fn host_call_fills_guest_buffers_and_rejects_bad_ranges() {
    let standard = testing::initialize(false, false).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    let mut config = Config::default();
    config.consume_fuel(true);
    #[cfg(feature = "memory_64")]
    config.wasm_memory64(true);
    let engine = Engine::new(&config);
    let mut linker = Linker::new(&engine);
    add_task_metrics_to_linker(&mut linker).unwrap();
    let word = if cfg!(feature = "memory_64") {
        "i64"
    } else {
        "i32"
    };
    let memory_type = if cfg!(feature = "memory_64") {
        "i64"
    } else {
        ""
    };
    // Status of a valid call at offset 0, of one with an executor buffer that
    // ends outside memory at offset 4 and of an empty one at offset 8.
    let wasm = wat::parse_str(format!(
        r#"(module
            (import "host" "xila_task_metrics"
                (func $metrics (param {word} {word} {word} {word} {word}) (result i32)))
            (memory (export "memory") {memory_type} 1)
            (func (export "_start")
                {word}.const 0
                {word}.const 16 {word}.const 64 {word}.const 4
                {word}.const 256 {word}.const 8
                call $metrics
                i32.store
                {word}.const 4
                {word}.const 16 {word}.const 65520 {word}.const 1
                {word}.const 0 {word}.const 0
                call $metrics
                i32.store
                {word}.const 8
                {word}.const 32 {word}.const 0 {word}.const 0
                {word}.const 0 {word}.const 0
                call $metrics
                i32.store
                {word}.const 12
                {word}.const 512 {word}.const 496 {word}.const 1
                {word}.const 576 {word}.const 1
                call $metrics
                i32.store))"#
    ))
    .unwrap();
    let module = Module::new(&engine, &wasm[..]).unwrap();
    let mut store = Store::new(
        &engine,
        GlobalStore {
            control: Default::default(),
            context,
            pending: None,
            #[cfg(feature = "graphics")]
            graphics: wasm::graphics::GraphicsState::new(context.graphics_manager),
            wasi: WasiContext {
                files: Default::default(),
                rights: Default::default(),
                next_fd: 3,
                arguments: vec![],
                environment: vec![],
                task,
                prestats: Default::default(),
                exit_code: None,
            },
        },
    );
    store.set_fuel(10_000).unwrap();
    let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
    let start = instance.get_typed_func::<(), ()>(&store, "_start").unwrap();
    run(&mut store, start, NonZeroU32::new(10_000).unwrap())
        .await
        .unwrap();

    let memory = instance.get_memory(&store, "memory").unwrap();
    let bytes = memory.data(&store);
    let word = |offset: usize| u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
    let half = |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
    assert_eq!(
        [half(0), half(4), half(8), half(12)],
        [
            xila_task_metrics::STATUS_SUCCESS as u32,
            xila_task_metrics::STATUS_INVALID_MEMORY as u32,
            xila_task_metrics::STATUS_SUCCESS as u32,
            xila_task_metrics::STATUS_INVALID_MEMORY as u32,
        ]
    );
    assert_eq!(&bytes[496..600], &[0; 104]);
    let (timestamp, executors, tasks) = (word(16), half(24), half(28));
    assert!(timestamp > 0 && executors >= 1 && tasks >= 1);
    // The first executor record: identifier zero, not a host address.
    assert_eq!(word(64), 0);
    assert!(word(64 + 24) > 0 && word(64 + 24) <= timestamp);
    // The first task record belongs to a known executor.
    assert!(word(256 + 16) < u64::from(executors));
}

/// A Rust guest that uses `wasm::task_metrics`: its import signature must
/// match the host's.
#[cfg(feature = "memory_32")]
#[task::test]
async fn guest_api_reads_metrics_through_the_runner() {
    let standard = testing::initialize(false, false).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    use xila::executable;

    executable::mount_executables!(
        context,
        context.virtual_file_system,
        task,
        &[("/applications/executables/wasm", wasm::WasmExecutable)]
    )
    .await
    .unwrap();
    let binary = executable::build_crate("xila-wasm-wasm-test").unwrap();
    testing::load_file(context.virtual_file_system, binary, "/task_metrics.wasm")
        .await
        .unwrap();
    let result = executable::execute(
        context,
        "/applications/executables/wasm",
        [
            "--developer-mode",
            "/task_metrics.wasm",
            "--",
            "--task-metrics",
        ]
        .map(String::from)
        .to_vec(),
        standard,
        None,
    )
    .await
    .unwrap()
    .join()
    .await;
    assert_eq!(result, 0);
}
