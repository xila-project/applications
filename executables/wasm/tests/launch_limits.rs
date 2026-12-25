//! The source and memory limits of a launch, on each engine of the build, and
//! the refusal of a launch when the allocator cannot provide a block.
#![cfg(any(feature = "engine_wasmi", feature = "engine_wamr"))]
#![allow(clippy::disallowed_types, reason = "host-only integration test")]

use core::{
    alloc::GlobalAlloc,
    ptr::NonNull,
    sync::atomic::{AtomicUsize, Ordering},
};
use std::alloc::System;

use xila::memory::{CapabilityFlags, Layout, ManagerTrait};
use xila::task;
use xila::{
    executable::{self, Standard},
    virtual_file_system::File,
};

/// An allocator that refuses a single allocation above a size.
struct LimitedMemoryManager {
    largest_allocation: AtomicUsize,
}

impl ManagerTrait for LimitedMemoryManager {
    unsafe fn allocate(&self, _: CapabilityFlags, layout: Layout) -> Option<NonNull<u8>> {
        if layout.size() > self.largest_allocation.load(Ordering::Relaxed) {
            return None;
        }
        // SAFETY: The caller gives a layout with a size.
        NonNull::new(unsafe { System.alloc(layout) })
    }

    unsafe fn deallocate(&self, pointer: NonNull<u8>, layout: Layout) {
        // SAFETY: The block came from `System` with this layout.
        unsafe { System.dealloc(pointer.as_ptr(), layout) };
    }

    fn get_used(&self) -> usize {
        0
    }

    fn get_free(&self) -> usize {
        isize::MAX as usize
    }
}

static MEMORY_MANAGER: LimitedMemoryManager = LimitedMemoryManager {
    largest_allocation: AtomicUsize::new(usize::MAX),
};
xila::memory::instantiate_global_allocator!(&MEMORY_MANAGER);

const SOURCE_LIMIT: usize = 1024;
const MEMORY_LIMIT: usize = 2 * 65_536;
const GROWTH_ALLOWANCE: usize = 65_536;
/// Larger than each block that a small guest needs.
const LARGEST_ALLOCATION: usize = 128 * 1024;
/// Status of a launch that the runner refused.
const REFUSED: isize = -1;

/// A module that exits with zero, or with another code if the memory does not
/// grow by one page one time only.
fn guest(declaration: &str, grows: bool) -> Vec<u8> {
    let body = if grows {
        r#"i32.const 1 memory.grow i32.const 1 i32.ne
           if i32.const 10 call $exit end
           i32.const 1 memory.grow i32.const -1 i32.ne
           if i32.const 11 call $exit end"#
    } else {
        ""
    };
    wat::parse_str(format!(
        r#"(module
          (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
          (memory (export "memory") {declaration})
          (func (export "_start") {body}))"#
    ))
    .unwrap()
}

/// Add a custom section, so that the module has exactly `length` bytes.
fn padded(mut binary: Vec<u8>, length: usize) -> Vec<u8> {
    // The length of the section has four LEB128 bytes. A longer encoding than
    // necessary is valid, so the arithmetic is the same for each size.
    let content = length - binary.len() - 5;
    assert!((4..1 << 28).contains(&content));
    binary.push(0);
    for shift in [0, 7, 14] {
        binary.push((content >> shift) as u8 | 0x80);
    }
    binary.push((content >> 21) as u8);
    binary.extend_from_slice(&[3, b'p', b'a', b'd']);
    binary.resize(length, 0);
    binary
}

async fn run(standard: &Standard<'static>, runner: &str, module: &[u8]) -> isize {
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    let path = "/applications/executables/limits.wasm";
    File::write_to_path(context.virtual_file_system, task, path, module)
        .await
        .unwrap();
    executable::execute(
        context,
        runner,
        vec!["--developer-mode".into(), path.into()],
        standard.duplicate().await.unwrap(),
        None,
    )
    .await
    .unwrap()
    .join()
    .await
}

async fn check_engine<E: wasm::Engine>(standard: &Standard<'static>, engine: E, name: &str) {
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    let limited = format!("/applications/executables/limited-{name}");
    let unlimited = format!("/applications/executables/default-{name}");
    let runner = wasm::WasmExecutable::new(engine);
    runner
        .with_options(wasm::LaunchOptions::with_limits(
            SOURCE_LIMIT,
            MEMORY_LIMIT,
            GROWTH_ALLOWANCE,
            wasm::DEFAULT_TABLE_ELEMENT_LIMIT,
        ))
        .mount(context, task, limited.as_str())
        .await
        .unwrap();
    runner
        .mount(context, task, unlimited.as_str())
        .await
        .unwrap();

    // The source limit, and one byte above it.
    let at_limit = padded(guest("1", false), SOURCE_LIMIT);
    assert_eq!(run(standard, &limited, &at_limit).await, 0, "{name}");
    let above = padded(guest("1", false), SOURCE_LIMIT + 1);
    assert_eq!(run(standard, &limited, &above).await, REFUSED, "{name}");

    // A declared minimum at the memory limit, and one byte above it.
    let minimum = guest(&format!("{MEMORY_LIMIT} (pagesize 1)"), false);
    assert_eq!(run(standard, &limited, &minimum).await, 0, "{name}");
    let minimum = guest(&format!("{} (pagesize 1)", MEMORY_LIMIT + 1), false);
    assert_eq!(run(standard, &limited, &minimum).await, REFUSED, "{name}");

    // A declared maximum above the limit, and no maximum: one growth fits.
    for declaration in ["1 4", "1"] {
        let growing = guest(declaration, true);
        assert_eq!(
            run(standard, &limited, &growing).await,
            0,
            "{name}: {declaration}"
        );
    }

    // The allocator refuses the source buffer, then the linear memory block.
    // A guest that needs less still runs.
    let small = guest("1 1", false);
    let large_source = padded(small.clone(), LARGEST_ALLOCATION + 1024);
    let large_memory = guest("4 4", false);
    for module in [&large_source, &large_memory] {
        assert_eq!(run(standard, &unlimited, module).await, 0, "{name}");
    }
    MEMORY_MANAGER
        .largest_allocation
        .store(LARGEST_ALLOCATION, Ordering::Relaxed);
    let source_status = run(standard, &unlimited, &large_source).await;
    let memory_status = run(standard, &unlimited, &large_memory).await;
    let small_status = run(standard, &unlimited, &small).await;
    MEMORY_MANAGER
        .largest_allocation
        .store(usize::MAX, Ordering::Relaxed);
    assert_eq!(
        (source_status, memory_status, small_status),
        (REFUSED, REFUSED, 0),
        "{name}"
    );
}

#[task::test]
async fn each_engine_applies_the_source_and_memory_limits() {
    let standard = testing::initialize(false, false).await;
    #[cfg(feature = "engine_wasmi")]
    check_engine(&standard, wasm::WasmiEngine::DEFAULT, "wasmi").await;
    #[cfg(feature = "engine_wamr")]
    check_engine(&standard, wasm::WamrEngine::DEFAULT, "wamr").await;
}
