extern crate std;

use super::*;
use wamr_rust_sdk::interpreter::{Arguments, Caller, Error as InterpreterError};

struct Recursion {
    source: Arc<[u8]>,
    boundary: *const u8,
    remaining: u32,
    nested: Option<core::result::Result<Call, InterpreterError>>,
}

fn reenter(mut caller: Caller<'_, Recursion>, _: Arguments<'_>) -> i32 {
    let state = caller.data_mut();
    if state.remaining != 0 {
        state.nested = Some(call_recursive_guest(
            state.source.clone(),
            state.boundary,
            state.remaining - 1,
        ));
    }
    0
}

fn call_recursive_guest(
    source: Arc<[u8]>,
    boundary: *const u8,
    remaining: u32,
) -> core::result::Result<Call, InterpreterError> {
    static IMPORTS: &[HostModule<Recursion>] = &[HostModule {
        name: c"test",
        functions: &[HostFunction::new(c"reenter", c"()", reenter)],
    }];
    let runtime = Runtime::new(IMPORTS)?;
    let module = runtime.load(source.to_vec())?;
    let mut instance = module.instantiate(
        Recursion {
            source,
            boundary,
            remaining,
            nested: None,
        },
        NonZeroU32::new(64 * 1024).unwrap(),
        0,
    )?;
    // SAFETY: The test runs all entries on the same thread. The boundary
    // leaves most of that thread's stack available below the check.
    unsafe { instance.set_native_stack_boundary(boundary) };
    let result = instance.call(c"_start", NonZeroU32::new(10_000).unwrap())?;
    instance.data_mut().nested.take().unwrap_or(Ok(result))
}

#[test]
fn recursive_guest_traps_when_reentry_runs_out_of_native_stack() {
    let source = wat::parse_str(
        r#"(module
            (import "test" "reenter" (func $reenter))
            (func $recurse (param $depth i32)
                (if (local.get $depth)
                    (then
                        (call $recurse (i32.sub (local.get $depth) (i32.const 1))))
                    (else (call $reenter))))
            (func (export "_start") (call $recurse (i32.const 128))))"#,
    )
    .unwrap();
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(move || {
            // Guest frames live on the interpreter stack. The import
            // reenters the guest to grow the native stack as well.
            let anchor = 0u8;
            let boundary = (&raw const anchor).wrapping_sub(64 * 1024);
            let source: Arc<[u8]> = source.into();
            assert_eq!(
                call_recursive_guest(source.clone(), boundary, 1).unwrap(),
                Call::Complete
            );
            let error = call_recursive_guest(source.clone(), boundary, 128).unwrap_err();
            assert!(
                matches!(&error, InterpreterError::Trap(message) if message.ends_with("native stack overflow")),
                "{error:?}"
            );
            // The host survives the overflow: the same boundary still admits a
            // shallow call, and the default boundary admits one as well.
            assert_eq!(
                call_recursive_guest(source.clone(), boundary, 1).unwrap(),
                Call::Complete
            );
            assert_eq!(
                call_recursive_guest(source, core::ptr::null(), 1).unwrap(),
                Call::Complete
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The loader accepts each length of the memory index 0.
#[test]
fn memory_fill_reads_the_complete_memory_index() {
    for index in [&[0x00][..], &[0x80, 0x00], &[0x80, 0x80, 0x80, 0x80, 0x00]] {
        // memory.fill(0, 7, 4)
        let mut body = std::vec![0x00, 0x41, 0x00, 0x41, 0x07, 0x41, 0x04, 0xfc, 0x0b];
        body.extend_from_slice(index);
        // if (i32.load(0) != 0x07070707) unreachable
        body.extend([0x41, 0x00, 0x28, 0x02, 0x00, 0x41, 0x87, 0x8e, 0x9c, 0x38]);
        body.extend([0x47, 0x04, 0x40, 0x00, 0x0b, 0x0b]);
        let mut module = b"\0asm\x01\0\0\0".to_vec();
        // The type () -> (), one function, one page of memory, and the export.
        module.extend(b"\x01\x04\x01\x60\x00\x00\x03\x02\x01\x00\x05\x03\x01\x00\x01");
        module.extend(b"\x07\x0a\x01\x06_start\x00\x00");
        module.extend([0x0a, body.len() as u8 + 2, 0x01, body.len() as u8]);
        module.extend(body);

        let runtime = Runtime::<()>::new(&[]).unwrap();
        let module = runtime.load(module).unwrap();
        let mut instance = module
            .instantiate((), NonZeroU32::new(64 * 1024).unwrap(), 1)
            .unwrap();
        let result = instance.call(c"_start", NonZeroU32::new(1_000).unwrap());
        assert_eq!(result.unwrap(), Call::Complete, "{index:x?}");
    }
}

#[test]
fn native_stack_margin_is_capped_at_half_the_stack() {
    let end = 0x1000;
    assert_eq!(native_stack_boundary_address(end, end), end);
    assert_eq!(native_stack_boundary_address(end - 1, end), end);
    assert_eq!(native_stack_boundary_address(end + 8193, end), end + 4096);
    assert_eq!(
        native_stack_boundary_address(end + 24 * 1024, end),
        end + 12 * 1024
    );
    assert_eq!(
        native_stack_boundary_address(end + 40 * 1024, end),
        end + 12 * 1024
    );
}

#[test]
fn a_runner_without_graphics_refuses_the_graphics_import() {
    let refusal = admission::check_import("xila_v1", "graphics_call", false);
    assert!(
        matches!(refusal, Err(Error::UnsupportedModule(message)) if message.contains("no graphics"))
    );
    assert!(admission::check_import("xila_v1", "graphics_call", true).is_ok());
    assert!(admission::check_import("xila_v1", "task_metrics", false).is_ok());
}

#[test]
fn refusals_of_wamr_say_what_the_board_lacks() {
    let error = instantiation_error(
        InterpreterError::Instantiation(
            "WASM module instantiate failed: allocate linear memory failed".into(),
        ),
        131_072,
    );
    assert!(matches!(
        error,
        Error::Limit(Limit::OutOfMemory { bytes: 131_072 })
    ));
    assert!(matches!(
        instantiation_error(InterpreterError::ExecutionEnvironment, 0),
        Error::Wamr(InterpreterError::ExecutionEnvironment)
    ));
    assert!(matches!(
        load_error(InterpreterError::UnlinkedImport),
        Error::UnsupportedModule(message) if message.contains("does not provide")
    ));
}

/// The block size in a refusal is the whole maximum of the module, or the
/// initial memory plus the growth allowance.
#[test]
fn memory_block_has_the_size_of_the_reservation() {
    let options = LaunchOptions::with_limits(64 * 1024, 128 * 1024, 64 * 1024, 16);
    let block =
        |module: &str| admission::check(&wat::parse_str(module).unwrap(), options, false).unwrap();
    assert_eq!(block("(module (memory 1))"), (2, 131_072));
    assert_eq!(block("(module (memory 1 1))"), (1, 65_536));
    assert_eq!(block("(module)"), (0, 0));
    // A declared maximum above the memory limit is lowered to it.
    assert_eq!(block("(module (memory 1 8))"), (2, 131_072));
    // A declared minimum above the memory limit is refused.
    assert!(matches!(
        admission::check(
            &wat::parse_str("(module (memory 3))").unwrap(),
            options,
            false
        ),
        Err(Error::Limit(Limit::MemorySize {
            required: 196_608,
            maximum: 131_072
        }))
    ));
}
