//! Runs the WASI functions on Wasmi.
//!
//! A pending call returns the `Suspend` host error. Wasmi keeps the frames of
//! the guest, and `execution::resume_call` completes the call, then resumes
//! the guest with its errno.

use wasmi::{Caller, Memory, Store};
use xila::executable::ExecutableContext;

use super::{Error, Interrupt, Outcome, Pending, WasiCaller, WasiContext};
use crate::host::{
    execution::{PendingCall, Suspend},
    operations::Stop,
    store::GlobalStore,
    translation::get_memory,
};

fn stop(data: &GlobalStore) -> Stop<'_> {
    Stop {
        control: &data.control,
        manager: data.context.task_manager,
        task: data.wasi.task,
    }
}

fn split<'a>(
    store: impl Into<wasmi::StoreContextMut<'a, GlobalStore>>,
    memory: Memory,
) -> (&'a mut WasiContext, &'a mut [u8]) {
    let (bytes, data) = memory.data_and_store_mut(store);
    (&mut data.wasi, bytes)
}

/// A Wasmi host call as a [`WasiCaller`].
pub(crate) struct WasmiCaller<'a, 'b> {
    caller: &'a mut Caller<'b, GlobalStore>,
}

impl WasiCaller for WasmiCaller<'_, '_> {
    fn context(&self) -> &'static ExecutableContext {
        self.caller.data().context
    }

    fn wasi(&mut self) -> &mut WasiContext {
        &mut self.caller.data_mut().wasi
    }

    // Shared by every WASI function, so it is not inlined.
    #[inline(never)]
    fn split(&mut self) -> Result<(&mut WasiContext, &mut [u8]), Error> {
        let memory = get_memory(self.caller).ok_or(Error::Fault)?;
        Ok(split(&mut *self.caller, memory))
    }

    fn stop(&self) -> Stop<'_> {
        stop(self.caller.data())
    }

    #[inline(never)]
    fn suspend(&mut self, pending: Pending) -> Interrupt {
        // Keep the memory handle, not its bytes: the completion borrows the
        // memory again.
        let memory = match pending {
            Pending::Yield => None,
            _ => get_memory(self.caller),
        };
        let data = self.caller.data_mut();
        debug_assert!(data.pending.is_none());
        data.pending = Some(PendingCall::Wasi {
            call: pending,
            memory,
        });
        Interrupt::Suspend
    }
}

/// Runs a WASI function in a Wasmi host function.
pub(crate) fn call(
    mut caller: Caller<'_, GlobalStore>,
    function: impl FnOnce(&mut WasmiCaller<'_, '_>) -> Outcome,
) -> Result<i32, wasmi::Error> {
    finish(function(&mut WasmiCaller {
        caller: &mut caller,
    }))
}

/// The result of the host function for `outcome`. Shared by every WASI
/// function, so it is not inlined.
#[inline(never)]
fn finish(outcome: Outcome) -> Result<i32, wasmi::Error> {
    match outcome {
        Ok(errno) => Ok(errno),
        Err(Interrupt::Suspend) => Err(wasmi::Error::host(Suspend)),
        Err(Interrupt::Exit) => Err(wasmi::Error::new("exit")),
        Err(Interrupt::Trap(message)) => {
            Err(wasmi::Error::new(message.to_str().unwrap_or_default()))
        }
    }
}

/// The store of a suspended Wasmi guest as a [`WasiCaller`], to complete its
/// pending call.
pub(crate) struct WasmiStore<'a> {
    pub store: &'a mut Store<GlobalStore>,
    pub memory: Option<Memory>,
}

impl WasiCaller for WasmiStore<'_> {
    fn context(&self) -> &'static ExecutableContext {
        self.store.data().context
    }

    fn wasi(&mut self) -> &mut WasiContext {
        &mut self.store.data_mut().wasi
    }

    fn split(&mut self) -> Result<(&mut WasiContext, &mut [u8]), Error> {
        let memory = self.memory.ok_or(Error::Fault)?;
        Ok(split(&mut *self.store, memory))
    }

    fn stop(&self) -> Stop<'_> {
        stop(self.store.data())
    }

    fn suspend(&mut self, _: Pending) -> Interrupt {
        // A completion writes its outputs. It does not start a new wait.
        Interrupt::Trap(c"nested WASI wait")
    }
}
