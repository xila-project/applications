mod caller;
#[cfg(all(test, feature = "memory_32"))]
mod conformance_backend;
#[cfg(all(test, feature = "engine_wasmi", feature = "memory_32"))]
mod conformance_wasmi {
    //! The WASI conformance tests on Wasmi.
    extern crate std;
    type Backend = super::conformance_backend::wasmi::Wasmi;
    include!("conformance.rs");
    include!("conformance_limits.rs");
}
#[cfg(all(
    test,
    feature = "engine_wamr",
    not(target_arch = "wasm32"),
    feature = "memory_32"
))]
mod conformance_wamr {
    //! The WASI conformance tests on WAMR.
    extern crate std;
    type Backend = super::conformance_backend::wamr::Wamr;
    include!("conformance.rs");
    include!("conformance_limits.rs");

    // The cases below exist on WAMR only.

    #[task::test]
    async fn a_wasi_call_that_waits_in_the_start_function_traps_with_its_cause() {
        use wamr_rust_sdk::interpreter::{Error as InterpreterError, Runtime};
        let guest = Guest::new().await;
        let context = guest.backend.instance.data().context;
        let runtime = Runtime::new(super::wamr_adapter::IMPORTS).unwrap();
        let module = runtime
            .load(
                wat::parse_str(
                    r#"(module
                    (import "wasi_snapshot_preview1" "sched_yield" (func $yield (result i32)))
                    (memory 1 1)
                    (func $start (drop (call $yield)))
                    (start $start))"#,
                )
                .unwrap(),
            )
            .unwrap();
        let wasi = WasiContext {
            files: Default::default(),
            next_fd: 3,
            arguments: Default::default(),
            environment: Default::default(),
            task: guest.task,
            prestats: Default::default(),
            exit_code: None,
        };
        let state = crate::host::wamr::State::new(context, guest.task, Default::default(), wasi);
        let error = module
            .instantiate(state, core::num::NonZeroU32::new(16 * 1024).unwrap(), 0)
            .map(|_| ())
            .unwrap_err();
        assert!(
            matches!(&error, InterpreterError::Instantiation(message)
                if message.contains("cannot wait in the start function")),
            "{error:?}"
        );
    }

    #[task::test]
    async fn a_device_that_is_not_ready_in_the_start_function_is_try_again() {
        use wamr_rust_sdk::interpreter::Runtime;
        let guest = Guest::new().await;
        let context = guest.backend.instance.data().context;
        let runtime = Runtime::new(super::wamr_adapter::IMPORTS).unwrap();
        // The start function keeps the errno of the read at address 0.
        let module = runtime
            .load(
                wat::parse_str(
                    r#"(module
                    (import "wasi_snapshot_preview1" "fd_read"
                      (func $read (param i32 i32 i32 i32) (result i32)))
                    (memory 1 1)
                    (data (i32.const 16) "\40\00\00\00\10\00\00\00")
                    (func $start (i32.store (i32.const 0)
                      (call $read (i32.const 0) (i32.const 16) (i32.const 1) (i32.const 32))))
                    (start $start))"#,
                )
                .unwrap(),
            )
            .unwrap();
        let (reader, _writer) =
            File::create_unnamed_pipe(guest.vfs, 64, xila::file_system::StateFlags::empty())
                .await
                .unwrap();
        let file = reader.into_synchronous_file();
        let mut wasi = WasiContext {
            files: Default::default(),
            next_fd: 3,
            arguments: Default::default(),
            environment: Default::default(),
            task: guest.task,
            prestats: Default::default(),
            exit_code: None,
        };
        let input = FileSystemItem::StandardInput(FileVariant { file });
        wasi.files.insert(0, input.into());
        let state = crate::host::wamr::State::new(context, guest.task, Default::default(), wasi);
        let mut instance = module
            .instantiate(state, core::num::NonZeroU32::new(16 * 1024).unwrap(), 1)
            .unwrap();
        let (state, memory) = instance.data_and_memory().unwrap();
        assert_eq!(memory[..4], errno(Error::Again).to_le_bytes());
        assert!(state.pending.is_none());
        assert!(state.wasi.files.contains_key(&0));
    }

    #[task::test]
    async fn a_second_wait_before_the_resume_traps_and_keeps_the_first() {
        let mut guest = Guest::new().await;
        guest.backend.instance.data_mut().pending = Some(super::Pending::Yield);
        let error = guest.try_call("sched_yield", &[]).unwrap_err();
        assert!(
            error.contains("waited before the previous wait completed"),
            "{error}"
        );
        assert!(matches!(
            guest.backend.instance.data().pending,
            Some(super::Pending::Yield)
        ));
    }

    #[task::test]
    async fn a_call_that_ends_while_a_wasi_call_waits_is_an_error() {
        use wamr_rust_sdk::interpreter::Call;
        let mut guest = Guest::new().await;
        let instance = &mut guest.backend.instance;
        assert!(crate::host::wamr::classify_call(instance.data(), Ok(Call::Complete)).is_ok());
        instance.data_mut().pending = Some(super::Pending::Yield);
        assert!(matches!(
            crate::host::wamr::classify_call(instance.data(), Ok(Call::Complete)),
            Err(crate::host::error::Error::UnsupportedModule(_))
        ));
    }
}
mod context;
mod control;
mod descriptor;
mod descriptor_map;
mod device_wait;
mod directory;
mod environment;
use super::wasi_error as error;
mod file;
use super::wasi_limits as limits;
mod offset;
pub(crate) mod path;
mod poll;
pub mod poll_memory;
#[cfg(test)]
mod poll_tests;
mod process;
pub(crate) mod random;
#[cfg(feature = "engine_wasmi")]
pub mod register;
mod rights;
mod scheduling;
mod socket;
mod time;
pub(crate) mod types;
use super::vector_snapshot;
#[cfg(all(feature = "engine_wamr", not(target_arch = "wasm32")))]
pub(crate) mod wamr_adapter;
#[cfg(feature = "engine_wasmi")]
pub(crate) mod wasmi_adapter;

pub use caller::Pending;
pub(crate) use caller::{Interrupt, Outcome, WasiCaller, complete};
pub use context::*;
pub use error::Error;

// Kept out of poll_memory.rs, which the translation test crate also compiles
// without the WASI error type.
impl From<poll_memory::PollError> for i32 {
    fn from(error: poll_memory::PollError) -> Self {
        use poll_memory::PollError;

        match error {
            PollError::Fault => Error::Fault,
            PollError::Invalid => Error::Inval,
            PollError::Io => Error::Io,
            PollError::NotSupported => Error::Notsup,
            PollError::Overflow => Error::Overflow,
        }
        .into()
    }
}
