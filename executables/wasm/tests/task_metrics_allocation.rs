//! A sample allocates its record buffers. This test refuses one of them, so it
//! has its own global allocator. The sampler does not depend on an engine.

#![cfg(all(
    feature = "engine_wasmi",
    feature = "task_metrics",
    feature = "memory_32",
    not(feature = "memory_64"),
    any(target_os = "linux", target_os = "macos")
))]
#![allow(clippy::disallowed_types, reason = "host-only test")]

use core::{
    num::NonZeroU32,
    ptr::NonNull,
    sync::atomic::{AtomicUsize, Ordering},
};

use wasm::{GlobalStore, WasiContext, add_task_metrics_to_linker, execution::run};
use wasmi::{Config, Engine, Linker, Module, Store};
use xila::{
    memory::{CapabilityFlags, Layout, ManagerTrait},
    task::{self, metrics::TaskMetrics},
};
use xila_task_metrics::{STATUS_BUSY, STATUS_SUCCESS};

/// The task records that the guest asks for. The count gives the task buffer a
/// size that no other allocation of the test has.
const TASK_CAPACITY: usize = 29;

/// Refuses each allocation of `refused_size` bytes.
struct RefusingManager {
    manager: testing_support::MemoryManager,
    refused_size: AtomicUsize,
    refusals: AtomicUsize,
}

impl ManagerTrait for RefusingManager {
    unsafe fn allocate(
        &self,
        capabilities: CapabilityFlags,
        layout: Layout,
    ) -> Option<NonNull<u8>> {
        if layout.size() == self.refused_size.load(Ordering::Relaxed) {
            self.refusals.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        unsafe { self.manager.allocate(capabilities, layout) }
    }

    unsafe fn deallocate(&self, pointer: NonNull<u8>, layout: Layout) {
        unsafe { self.manager.deallocate(pointer, layout) }
    }

    fn get_used(&self) -> usize {
        self.manager.get_used()
    }

    fn get_free(&self) -> usize {
        self.manager.get_free()
    }
}

static MEMORY_MANAGER: RefusingManager = RefusingManager {
    manager: testing_support::MemoryManager::new(),
    refused_size: AtomicUsize::new(0),
    refusals: AtomicUsize::new(0),
};
xila::memory::instantiate_global_allocator!(&MEMORY_MANAGER);

#[task::test]
async fn a_failed_allocation_returns_busy_and_writes_nothing() {
    let standard = testing::initialize(false, false).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    let mut config = Config::default();
    config.consume_fuel(true);
    let engine = Engine::new(&config);
    let mut linker = Linker::new(&engine);
    add_task_metrics_to_linker(&mut linker).unwrap();
    let wasm = wat::parse_str(format!(
        r#"(module
            (import "xila_v1" "task_metrics"
                (func $metrics (param i32 i32 i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (func (export "_start")
                (i32.store (i32.const 0)
                    (call $metrics
                        (i32.const 1) (i32.const 32) (i32.const 64) (i32.const 4)
                        (i32.const 256) (i32.const {TASK_CAPACITY})))))"#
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
            task_metrics: wasm::TaskMetricsState::new(wasm::LaunchOptions {
                allow_per_task_metrics: true,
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
    let limit = NonZeroU32::new(10_000).unwrap();
    let status = |bytes: &[u8]| i32::from_le_bytes(bytes[..4].try_into().unwrap());

    MEMORY_MANAGER
        .refused_size
        .store(TASK_CAPACITY * size_of::<TaskMetrics>(), Ordering::Relaxed);
    run(&mut store, start, limit).await.unwrap();
    MEMORY_MANAGER.refused_size.store(0, Ordering::Relaxed);
    assert_eq!(MEMORY_MANAGER.refusals.load(Ordering::Relaxed), 1);
    let bytes = memory.data(&store);
    assert_eq!(status(bytes), STATUS_BUSY);
    assert!(bytes[4..].iter().all(|&byte| byte == 0xaa));

    // The failure does not use the sample interval of the guest. Only the board
    // limit must expire.
    task::sleep(core::time::Duration::from_millis(60)).await;
    run(&mut store, start, limit).await.unwrap();
    assert_eq!(status(memory.data(&store)), STATUS_SUCCESS);
}
