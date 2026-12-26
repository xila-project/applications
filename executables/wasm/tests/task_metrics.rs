#![cfg(all(
    feature = "engine_wasmi",
    any(target_os = "linux", target_os = "macos")
))]
#![allow(clippy::disallowed_types, reason = "host-only test")]
testing_support::instantiate_global_allocator!();

#[path = "support/task_metrics.rs"]
mod support;

use std::num::NonZeroU32;

use wasm::{GlobalStore, WasiContext, add_task_metrics_to_linker, execution::run};
use wasmi::{Config, Engine, Linker, Module, Store};
use xila::task;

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
            (import "xila_v1" "task_metrics"
                (func $metrics (param i32 {word} {word} {word} {word} {word}) (result i32)))
            (memory (export "memory") {memory_type} 1)
            (func (export "_start")
                {calls}))"#,
        calls = support::calls(word),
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

        support::check(memory.data(&store), grant, &mut executor_identifier);
    }

    #[cfg(all(feature = "memory_32", feature = "task_metrics"))]
    {
        use xila::executable;

        // Give the next guest its own sampling state and let the board limit expire.
        task::Manager::sleep(std::time::Duration::from_millis(60)).await;
        wasm::WasmExecutable::new(wasm::WasmiEngine::DEFAULT)
            .mount(context, task, "/applications/executables/wasm")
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

#[cfg(feature = "task_metrics")]
#[task::test]
async fn cancellation_discards_a_suspended_task_metrics_call() {
    let standard = testing::initialize(false, false).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    // Wait out the board limit left by another test in the same process.
    task::Manager::sleep(std::time::Duration::from_millis(60)).await;
    let mut config = Config::default();
    config.consume_fuel(true);
    #[cfg(feature = "memory_64")]
    config.wasm_memory64(true);
    let engine = Engine::new(&config);
    let mut linker = Linker::new(&engine);
    add_task_metrics_to_linker(&mut linker).unwrap();
    let entered = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let entered_by_guest = entered.clone();
    linker
        .func_wrap("test", "enter", move || {
            entered_by_guest.store(true, std::sync::atomic::Ordering::Release);
        })
        .unwrap();
    let (word, memory_type) = if cfg!(feature = "memory_64") {
        ("i64", "i64")
    } else {
        ("i32", "")
    };
    let wasm = wat::parse_str(format!(
        r#"(module
            (import "test" "enter" (func $enter))
            (import "xila_v1" "task_metrics"
                (func $metrics (param i32 {word} {word} {word} {word} {word}) (result i32)))
            (memory (export "memory") {memory_type} 1)
            (func (export "_start")
                call $enter
                i32.const 1
                {word}.const 8 {word}.const 32 {word}.const 1 {word}.const 96 {word}.const 1
                call $metrics
                drop
                unreachable))"#,
    ))
    .unwrap();
    let module = Module::new(&engine, &wasm[..]).unwrap();
    let mut store = Store::new(
        &engine,
        GlobalStore {
            resource_limits: Default::default(),
            control: Default::default(),
            context,
            pending: None,
            task_metrics: wasm::TaskMetricsState::default(),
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
    let control = store.data().control.clone();
    let start = instance.get_typed_func::<(), ()>(&store, "_start").unwrap();
    let result = {
        let mut call = std::pin::pin!(run(&mut store, start, NonZeroU32::new(10_000).unwrap()));
        // Poll by hand until the metrics call waits. A second task could run
        // too late, because the executor does not define the order of tasks.
        std::future::poll_fn(|context| {
            assert!(call.as_mut().poll(context).is_pending());
            if entered.load(std::sync::atomic::Ordering::Acquire) {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        })
        .await;
        control.request_stop();
        call.await
    };
    assert_eq!(format!("{:?}", result.unwrap_err()), "Interrupted");
    assert!(store.data().pending.is_none());
    assert!(memory.data(&store)[..192].iter().all(|&byte| byte == 0xaa));
}
