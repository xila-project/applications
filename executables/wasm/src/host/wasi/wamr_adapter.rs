//! The WAMR adapter of the WASI functions.
//!
//! WAMR calls an import as a plain function: it cannot wait. A WASI function
//! that must wait gives its [`Pending`] operation to `suspend`. `suspend`
//! stores the operation in the guest state and stops the guest after the
//! import returns. The import returns a placeholder result.
//!
//! On resume, the engine completes the operation. Then it replaces the
//! placeholder with the errno of the operation
//! (`Instance::resume_with_result`). The guest sees the result of the call as
//! if the import had waited.
//!
//! WAMR runs the start function during the instantiation, and that call
//! cannot suspend. A WASI call that waits in a start function traps with a
//! message that names this cause.

use core::ffi::CStr;

use wamr_rust_sdk::interpreter::Instance;
pub(crate) use wamr_rust_sdk::interpreter::{Arguments, Parameter, signature, signature_text};
use xila::executable::ExecutableContext;

use super::{Error, Interrupt, Outcome, Pending, WasiCaller, WasiContext};
use crate::host::{operations::Stop, wamr::State};

pub(crate) type Caller<'call> = wamr_rust_sdk::interpreter::Caller<'call, State>;
pub(crate) type HostFunction = wamr_rust_sdk::interpreter::HostFunction<State>;
pub(crate) type Module = wamr_rust_sdk::interpreter::HostModule<State>;

/// The imports of a WAMR guest: the host module of the engine, then the WASI
/// functions. Several entries share the WASI module name.
pub(crate) static IMPORTS: &[Module] = &[
    crate::host::wamr::HOST_MODULE,
    super::environment::WAMR_MODULE,
    super::file::WAMR_MODULE,
    super::control::WAMR_MODULE,
    super::time::WAMR_MODULE,
    super::random::WAMR_MODULE,
    super::process::WAMR_MODULE,
    super::scheduling::WAMR_MODULE,
    super::poll::WAMR_MODULE,
    super::directory::WAMR_MODULE,
    super::path::WAMR_MODULE,
    super::descriptor::WAMR_MODULE,
    super::offset::WAMR_MODULE,
    super::socket::WAMR_MODULE,
];

/// Converts a literal that ends with a NUL byte.
pub(crate) const fn cstr(text: &'static str) -> &'static CStr {
    match CStr::from_bytes_with_nul(text.as_bytes()) {
        Ok(text) => text,
        Err(_) => panic!("the name must end with one NUL byte"),
    }
}

/// A scalar parameter of a WASI import.
pub(crate) trait Argument: Sized {
    const PARAMETER: Parameter;

    /// Reads the argument at `index`, then moves `index` to the next one.
    fn read(arguments: &Arguments<'_>, index: &mut usize) -> Self;
}

macro_rules! argument {
    ($type:ty, $parameter:ident, $read:ident) => {
        impl Argument for $type {
            const PARAMETER: Parameter = Parameter::$parameter;

            fn read(arguments: &Arguments<'_>, index: &mut usize) -> Self {
                // The parameter list of the import gives the type, so the
                // read cannot fail.
                let value = arguments.$read(*index).unwrap_or_default();
                *index += 1;
                value as $type
            }
        }
    };
}

argument!(i32, I32, i32);
argument!(u32, I32, i32);
argument!(i64, I64, i64);
argument!(u64, I64, i64);

/// The guest of a WASI import.
pub(crate) struct ImportCaller<'a, 'call> {
    caller: &'a mut Caller<'call>,
}

impl WasiCaller for ImportCaller<'_, '_> {
    fn context(&self) -> &'static ExecutableContext {
        self.caller.data().context
    }

    fn wasi(&mut self) -> &mut WasiContext {
        &mut self.caller.data_mut().wasi
    }

    fn split(&mut self) -> Result<(&mut WasiContext, &mut [u8]), Error> {
        let (state, memory) = self.caller.data_and_memory().ok_or(Error::Fault)?;
        Ok((&mut state.wasi, memory))
    }

    fn stop(&self) -> Stop<'_> {
        self.caller.data().stop()
    }

    fn can_suspend(&self) -> bool {
        !self.caller.data().in_start_function
    }

    #[inline(never)]
    fn suspend(&mut self, pending: Pending) -> Interrupt {
        let state = self.caller.data_mut();
        if state.in_start_function {
            return Interrupt::Trap(c"a WASI call cannot wait in the start function on WAMR");
        }
        if state.pending.is_some() {
            // The guest stops after each import that waits, so a second wait
            // before the resume is a host error. Keep the first operation.
            return Interrupt::Trap(c"a WASI call waited before the previous wait completed");
        }
        state.pending = Some(pending);
        // The interpreter stops before the next guest instruction, after the
        // import returns.
        self.caller.suspend();
        Interrupt::Suspend
    }
}

/// Runs a WASI function as a WAMR import and returns its result.
pub(crate) fn call(
    mut caller: Caller<'_>,
    function: impl FnOnce(&mut ImportCaller<'_, '_>) -> Outcome,
) -> i32 {
    let outcome = function(&mut ImportCaller {
        caller: &mut caller,
    });
    finish(caller, outcome)
}

/// The result of the import for `outcome`. Shared by every WASI function, so
/// it is not inlined.
#[inline(never)]
fn finish(mut caller: Caller<'_>, outcome: Outcome) -> i32 {
    match outcome {
        Ok(errno) => errno,
        // A placeholder. The resume replaces it with the errno.
        Err(Interrupt::Suspend) => 0,
        Err(Interrupt::Exit) => {
            caller.trap(c"WASI process exit");
            0
        }
        Err(Interrupt::Trap(message)) => {
            caller.trap(message);
            0
        }
    }
}

/// The guest of a suspended WASI call, while the engine completes it.
pub(crate) struct SuspendedCaller<'a, 'module, 'runtime> {
    pub instance: &'a mut Instance<'module, 'runtime, State>,
}

impl WasiCaller for SuspendedCaller<'_, '_, '_> {
    fn context(&self) -> &'static ExecutableContext {
        self.instance.data().context
    }

    fn wasi(&mut self) -> &mut WasiContext {
        &mut self.instance.data_mut().wasi
    }

    fn split(&mut self) -> Result<(&mut WasiContext, &mut [u8]), Error> {
        let (state, memory) = self.instance.data_and_memory().ok_or(Error::Fault)?;
        Ok((&mut state.wasi, memory))
    }

    fn stop(&self) -> Stop<'_> {
        self.instance.data().stop()
    }

    fn suspend(&mut self, _: Pending) -> Interrupt {
        // A completion writes its outputs. It does not start a new wait.
        Interrupt::Trap(c"nested WASI wait")
    }
}

/// Completes a suspended WASI call, then resumes the guest with its errno.
pub(crate) async fn resume(
    instance: &mut Instance<'_, '_, State>,
    pending: Pending,
    budget: core::num::NonZeroU32,
) -> crate::host::error::Result<
    core::result::Result<wamr_rust_sdk::interpreter::Call, wamr_rust_sdk::interpreter::Error>,
> {
    let errno = super::complete(&mut SuspendedCaller { instance }, pending).await?;
    instance.data().stop().check()?;
    // Only `ImportCaller::suspend` stores a pending operation, in a WASI
    // import that returns an i32. The SDK refuses any other suspension.
    Ok(instance.resume_with_result(errno, budget))
}
