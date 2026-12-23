//! Guest address 0 is valid linear memory. A range outside the memory stays
//! refused, on both engines.

#![cfg(all(
    feature = "engine_wasmi",
    feature = "engine_wamr",
    not(feature = "memory_64"),
    target_os = "linux"
))]
#![allow(clippy::disallowed_types, reason = "host-only test")]

use core::task::{Context, Poll};
use std::sync::Mutex;
use wasm::{Engine, WamrEngine, WasmExecutable, WasmiEngine};
use xila::{
    executable::{self, Standard},
    file_system::{
        AccessFlags, DirectBaseOperations, DirectCharacterDevice, MountOperations, Size,
    },
    task,
    virtual_file_system::File,
};

testing_support::instantiate_global_allocator!();

static OUTPUT: Mutex<Vec<u8>> = Mutex::new(Vec::new());

struct OutputDevice;

impl MountOperations for OutputDevice {}
impl DirectCharacterDevice for OutputDevice {}

impl DirectBaseOperations for OutputDevice {
    fn read(
        &self,
        _: &mut Context<'_>,
        _: &mut [u8],
        _: Size,
    ) -> Poll<xila::io_error::Result<usize>> {
        Poll::Ready(Err(xila::io_error::Kind::Unsupported))
    }

    fn write(
        &self,
        _: &mut Context<'_>,
        buffer: &[u8],
        _: Size,
    ) -> Poll<xila::io_error::Result<usize>> {
        OUTPUT.lock().unwrap().extend_from_slice(buffer);
        Poll::Ready(Ok(buffer.len()))
    }
}

/// `EFAULT` of WASI.
const FAULT: u32 = 21;

/// The size of the one page of the guest.
const END: u32 = 65536;

/// The length of a `u32` that wraps the address space from every offset.
const WRAP: u32 = u32::MAX;

/// A guest that makes each call of `calls` and exits with the number of the
/// first one that does not return its expected errno, or with 0.
fn guest(calls: &[(&str, u32)]) -> Vec<u8> {
    let mut body = String::new();
    for (index, (call, errno)) in calls.iter().enumerate() {
        let number = index + 1;
        body.push_str(&format!(
            "(if (i32.ne {call} (i32.const {errno})) (then (call $exit (i32.const {number}))))\n"
        ));
    }
    wat::parse_str(format!(
        r#"(module
            (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
            (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
            (import "wasi_snapshot_preview1" "random_get" (func $random (param i32 i32) (result i32)))
            (import "wasi_snapshot_preview1" "clock_time_get" (func $clock (param i32 i64 i32) (result i32)))
            (import "wasi_snapshot_preview1" "args_get" (func $arguments (param i32 i32) (result i32)))
            (import "wasi_snapshot_preview1" "args_sizes_get" (func $argument_sizes (param i32 i32) (result i32)))
            (import "wasi_snapshot_preview1" "poll_oneoff" (func $poll (param i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1 1)
            (func $vector (param $table i32) (param $buffer i32) (param $length i32)
                (i32.store (local.get $table) (local.get $buffer))
                (i32.store offset=4 (local.get $table) (local.get $length)))
            (func $expect (param $condition i32) (result i32)
                (i32.eqz (local.get $condition)))
            (func (export "_start")
                {body}))"#
    ))
    .unwrap()
}

/// Requests that use address 0. All of them are valid.
fn valid_at_zero() -> Vec<u8> {
    guest(&[
        // A clock subscription of zeros at address 0: it elapses at once.
        (
            "(call $poll (i32.const 0) (i32.const 64) (i32.const 1) (i32.const 128))",
            0,
        ),
        (
            "(call $expect (i32.eq (i32.load (i32.const 128)) (i32.const 1)))",
            0,
        ),
        // Events at address 0.
        (
            "(call $poll (i32.const 200) (i32.const 0) (i32.const 1) (i32.const 128))",
            0,
        ),
        // Outputs at address 0.
        ("(call $clock (i32.const 0) (i64.const 1) (i32.const 0))", 0),
        ("(call $argument_sizes (i32.const 0) (i32.const 4))", 0),
        ("(call $arguments (i32.const 0) (i32.const 512))", 0),
        (
            "(call $expect (i32.eq (i32.load (i32.const 0)) (i32.const 512)))",
            0,
        ),
        ("(call $random (i32.const 0) (i32.const 16))", 0),
        // The whole memory, from its first byte to its last.
        ("(call $random (i32.const 0) (i32.const 65536))", 0),
        // A buffer at address 0.
        (
            "(block (result i32)
                (i32.store (i32.const 0) (i32.const 0x6f72657a))
                (call $vector (i32.const 16) (i32.const 0) (i32.const 4))
                (call $write (i32.const 1) (i32.const 16) (i32.const 1) (i32.const 32)))",
            0,
        ),
        // A vector table at address 0.
        (
            "(block (result i32)
                (i32.store (i32.const 64) (i32.const 0x6c626174))
                (call $vector (i32.const 0) (i32.const 64) (i32.const 4))
                (call $write (i32.const 1) (i32.const 0) (i32.const 1) (i32.const 32)))",
            0,
        ),
    ])
}

/// Requests with a range outside the memory. All of them are refused, and
/// none writes a byte.
fn outside_memory() -> Vec<u8> {
    let random = |offset: u32, length: u32| {
        format!("(call $random (i32.const {offset}) (i32.const {length}))")
    };
    let write = |table: u32, count: u32, result: u32| {
        format!(
            "(call $write (i32.const 1) (i32.const {table}) (i32.const {count}) (i32.const {result}))"
        )
    };
    let vector = |buffer: u32, length: u32| {
        format!(
            "(block (result i32)
                (call $vector (i32.const 16) (i32.const {buffer}) (i32.const {length}))
                (call $write (i32.const 1) (i32.const 16) (i32.const 1) (i32.const 32)))"
        )
    };
    let untouched = |offset: u32| {
        format!("(call $expect (i32.eq (i32.load8_u (i32.const {offset})) (i32.const 0)))")
    };
    let mut calls = vec![
        (random(END, 1), FAULT),
        (random(END - 1, 2), FAULT),
        (random(0, END + 1), FAULT),
        (random(0, WRAP), FAULT),
        (random(1, WRAP), FAULT),
        (random(WRAP, 2), FAULT),
        (untouched(0), 0),
        (untouched(END - 1), 0),
        (vector(END, 1), FAULT),
        (vector(END - 1, 2), FAULT),
        (vector(0, END + 1), FAULT),
        (vector(0, WRAP), FAULT),
        (vector(1, WRAP), FAULT),
        (vector(WRAP, 2), FAULT),
        (write(END - 4, 1, 32), FAULT),
        (write(WRAP - 3, 1, 32), FAULT),
        // The size of this table wraps 32 bits.
        (write(END - 8, 0x2000_0001, 32), FAULT),
        (write(16, 0, END - 2), FAULT),
        (
            format!(
                "(call $argument_sizes (i32.const {}) (i32.const 0))",
                END - 2
            ),
            FAULT,
        ),
        (
            format!(
                "(call $poll (i32.const {}) (i32.const 0) (i32.const 1) (i32.const 0))",
                END - 40
            ),
            FAULT,
        ),
        (
            "(call $poll (i32.const 0) (i32.const -16) (i32.const 1) (i32.const 128))".into(),
            FAULT,
        ),
        (untouched(0), 0),
        (untouched(END - 1), 0),
    ];
    let calls: Vec<(&str, u32)> = calls
        .iter_mut()
        .map(|(call, errno)| (call.as_str(), *errno))
        .collect();
    guest(&calls)
}

/// `clock_time_get` traps on an output outside the memory, instead of
/// returning an errno.
fn clock_outside_memory() -> Vec<u8> {
    let call = format!(
        "(call $clock (i32.const 0) (i64.const 1) (i32.const {}))",
        END - 4
    );
    guest(&[(&call, 0)])
}

#[task::test]
async fn both_engines_accept_address_zero_and_refuse_ranges_outside_memory() {
    let standard = testing::initialize(false, false).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    let filesystem = context.virtual_file_system;
    filesystem
        .mount_character_device(task, "/output", OutputDevice)
        .await
        .unwrap();
    File::write_to_path(filesystem, task, "/zero.wasm", &valid_at_zero())
        .await
        .unwrap();
    File::write_to_path(filesystem, task, "/outside.wasm", &outside_memory())
        .await
        .unwrap();
    File::write_to_path(filesystem, task, "/clock.wasm", &clock_outside_memory())
        .await
        .unwrap();

    let wasmi = run(&standard, WasmiEngine::DEFAULT, "/wasmi").await;
    let wamr = run(&standard, WamrEngine::DEFAULT, "/wamr").await;
    // A status is the negated number of the first wrong call of a guest, and
    // -1 for a trap.
    let expected = [(0, b"zerotabl".to_vec()), (0, Vec::new()), (-1, Vec::new())];
    assert_eq!((wasmi, wamr), (expected.clone(), expected));
}

async fn run(
    standard: &Standard<'static>,
    engine: impl Engine,
    path: &str,
) -> [(isize, Vec<u8>); 3] {
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    let filesystem = context.virtual_file_system;
    WasmExecutable::new(engine)
        .mount(context, task, path)
        .await
        .unwrap();

    let mut results: [(isize, Vec<u8>); 3] = Default::default();
    let guests = ["/zero.wasm", "/outside.wasm", "/clock.wasm"];
    for (result, guest) in results.iter_mut().zip(guests) {
        let mut streams = standard.duplicate().await.unwrap();
        OUTPUT.lock().unwrap().clear();
        streams.standard_out = File::open(filesystem, task, "/output", AccessFlags::Write.into())
            .await
            .unwrap();
        let arguments = vec!["--developer-mode".into(), guest.into()];
        let status = executable::execute(context, path, arguments, streams, None)
            .await
            .unwrap()
            .join()
            .await;
        *result = (status, OUTPUT.lock().unwrap().clone());
    }
    results
}
