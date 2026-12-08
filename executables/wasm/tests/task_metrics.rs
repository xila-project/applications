#![cfg(not(feature = "wamr"))]
#![cfg(all(feature = "host", any(target_os = "linux", target_os = "macos")))]
#![allow(clippy::disallowed_types, reason = "host-only test")]
testing_support::instantiate_global_allocator!();

use std::num::NonZeroU32;

use wasm::{GlobalStore, WasiContext, add_task_metrics_to_linker, execution::run};
use wasmi::{Config, Engine, Linker, Module, Store};
use xila::task;
use xila_task_metrics::{STATUS_BUSY, STATUS_INVALID_MEMORY, STATUS_SUCCESS, STATUS_UNAVAILABLE};

/// Run the actual import with raw offsets in 32-bit or 64-bit guest memory.
#[task::test]
async fn host_call_applies_task_metrics_policy() {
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
    let (word, memory_type) = if cfg!(feature = "memory_64") {
        ("i64", "i64")
    } else {
        ("i32", "")
    };
    let wasm = wat::parse_str(format!(
        r#"(module
            (import "host" "xila_task_metrics"
                (func $metrics (param {word} {word} {word} {word} {word}) (result i32)))
            (memory (export "memory") {memory_type} 1)
            (func (export "_start")
                {word}.const 0
                {word}.const 32 {word}.const 64 {word}.const 4
                {word}.const 256 {word}.const 4
                call $metrics
                i32.store
                {word}.const 4
                {word}.const 384 {word}.const 640 {word}.const 1
                {word}.const 672 {word}.const 1
                call $metrics
                i32.store
                {word}.const 8
                {word}.const 416 {word}.const 65520 {word}.const 1
                {word}.const 0 {word}.const 0
                call $metrics
                i32.store
                {word}.const 12
                {word}.const 512 {word}.const 496 {word}.const 1
                {word}.const 576 {word}.const 1
                call $metrics
                i32.store
                {word}.const 16
                {word}.const 448 {word}.const 704 {word}.const 1
                {word}.const 65520 {word}.const 1
                call $metrics
                i32.store))"#
    ))
    .unwrap();
    let module = Module::new(&engine, &wasm[..]).unwrap();

    let grants: &[bool] = if cfg!(feature = "task_metrics") {
        &[false, true]
    } else {
        &[false]
    };
    let mut executor_identifier = None;
    for &grant in grants {
        if grant {
            task::Manager::sleep(std::time::Duration::from_millis(60)).await;
        }
        let mut store = Store::new(
            &engine,
            GlobalStore {
                resource_limits: Default::default(),
                control: Default::default(),
                context,
                pending: None,
                #[cfg(feature = "task_metrics")]
                task_metrics: wasm::TaskMetricsState::new(wasm::LaunchOptions {
                    allow_per_task_metrics: grant,
                    ..Default::default()
                }),
                #[cfg(feature = "graphics")]
                graphics: wasm::graphics::GraphicsState::new(context.graphics_manager),
                wasi: WasiContext {
                    files: Default::default(),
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
        let memory = instance.get_memory(&store, "memory").unwrap();
        memory.data_mut(&mut store).fill(0xaa);
        let start = instance.get_typed_func::<(), ()>(&store, "_start").unwrap();
        run(&mut store, start, NonZeroU32::new(10_000).unwrap())
            .await
            .unwrap();

        let bytes = memory.data(&store);
        let word =
            |offset: usize| u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
        let half =
            |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        let statuses = [0, 4, 8, 12, 16].map(|offset| half(offset) as i32);
        if !cfg!(feature = "task_metrics") {
            assert_eq!(statuses, [STATUS_UNAVAILABLE; 5]);
            assert!(bytes[20..].iter().all(|&byte| byte == 0xaa));
            continue;
        }
        assert_eq!(
            statuses,
            [
                STATUS_SUCCESS,
                STATUS_BUSY,
                STATUS_INVALID_MEMORY,
                STATUS_INVALID_MEMORY,
                STATUS_INVALID_MEMORY
            ]
        );
        assert!(bytes[384..].iter().all(|&byte| byte == 0xaa));
        let (timestamp, executors, tasks) = (word(32), half(40), half(44));
        assert!(timestamp > 0 && executors >= 1);
        assert_eq!(word(48), xila_task_metrics::RECORD_VERSION);
        let identifier = word(64);
        assert_ne!(identifier, xila_task_metrics::NO_EXECUTOR);
        assert!(word(88) > 0 && word(88) <= timestamp);
        if grant {
            assert_eq!(Some(identifier), executor_identifier);
            assert!(tasks >= 1);
            assert_eq!(word(256 + 24), identifier);
        } else {
            executor_identifier = Some(identifier);
            assert_eq!(tasks, 0);
            assert_eq!(bytes[256..384], [0xaa; 128]);
        }
    }

    #[cfg(all(feature = "memory_32", feature = "task_metrics"))]
    {
        use xila::executable;

        // Give the next guest its own sampling state and let the board limit expire.
        task::Manager::sleep(std::time::Duration::from_millis(60)).await;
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
                "--allow-per-task-metrics",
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
}
