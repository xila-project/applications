//! The interface between the WASI functions and the engine that runs the guest.
//!
//! The WASI functions do not depend on an engine. They reach the guest through
//! [`WasiCaller`]: the WASI state of the process and the current guest memory.
//! A function returns an errno, or an [`Interrupt`] when the engine must act:
//! suspend the guest, end the process, or trap. A function that must wait
//! gives its [`Pending`] operation to [`WasiCaller::suspend`] first. Each
//! engine has a thin adapter that implements [`WasiCaller`] and registers the
//! functions.
//!
//! The adapters are `wasmi_adapter` and `wamr_adapter`.
//!
//! A pending operation keeps guest offsets, never a reference into guest
//! memory: the memory can grow, and move, while the call waits. [`complete`]
//! borrows the memory again when the operation ends.

use xila::executable::ExecutableContext;

use super::{Error, WasiContext, path::PendingPathCall, poll_memory::PollRequest};
use crate::host::{
    error::Result,
    operations::Stop,
    translation::{GuestMemory, GuestSlice},
};

/// The guest of a WASI call, as an engine gives it.
pub(crate) trait WasiCaller {
    /// The services of the executable that runs the guest.
    fn context(&self) -> &'static ExecutableContext;

    /// The WASI state of the process.
    fn wasi(&mut self) -> &mut WasiContext;

    /// The WASI state and the bytes of the guest memory, with its current
    /// size. `EFAULT` if the guest has no memory.
    fn split(&mut self) -> core::result::Result<(&mut WasiContext, &mut [u8]), Error>;

    /// The conditions that stop the guest while a pending call waits.
    fn stop(&self) -> Stop<'_>;

    /// Whether the engine can suspend the guest now. A call that has a result
    /// for an operation that would wait checks this before [`Self::suspend`].
    fn can_suspend(&self) -> bool {
        true
    }

    /// Keeps `pending` until the engine suspends the guest. Returns the
    /// interrupt that suspends it.
    fn suspend(&mut self, pending: Pending) -> Interrupt;

    /// The guest memory with its current size. `EFAULT` if the guest has no memory.
    fn memory(&mut self) -> core::result::Result<GuestMemory<'_>, Error> {
        let (_, bytes) = self.split()?;
        Ok(GuestMemory::new(bytes))
    }
}

/// An operation that cannot complete without a wait. The engine suspends the
/// guest, calls [`complete`], and gives its errno to the guest as the result
/// of the call.
pub enum Pending {
    /// `sched_yield`: let the other tasks run.
    Yield,
    /// `poll_oneoff`: wait for a clock or a descriptor.
    Poll(PollRequest),
    /// An operation on the virtual file system: a path call, or a device
    /// operation that waits (`device_wait`).
    Path(PendingPathCall),
    /// `random_get`: fill the buffer in parts.
    Random(GuestSlice<u8>),
}

/// Why a WASI function did not return an errno.
///
/// It holds no pending operation, so that an [`Outcome`] fits in registers.
/// [`WasiCaller::suspend`] keeps the operation.
pub(crate) enum Interrupt {
    /// Suspend the guest until the pending operation completes.
    Suspend,
    /// `proc_exit` or a terminating `proc_raise`. The exit code is in
    /// [`WasiContext::exit_code`].
    Exit,
    /// End the call with this trap message.
    Trap(&'static core::ffi::CStr),
}

/// The errno of a WASI function, or the interrupt that replaces it.
pub(crate) type Outcome = core::result::Result<i32, Interrupt>;

/// Waits until `pending` completes, then writes its outputs to the guest
/// memory and returns its errno.
///
/// Returns an error if the guest is stopped during the wait.
pub(crate) async fn complete<C: WasiCaller>(caller: &mut C, pending: Pending) -> Result<i32> {
    match pending {
        Pending::Yield => {
            xila::task::yield_throttled().await;
            Ok(0)
        }
        Pending::Poll(request) => super::poll::complete(caller, request).await,
        Pending::Path(operation) => {
            let result =
                crate::host::operations::wait_for_operation(caller.stop(), operation.0).await?;
            Ok(super::path::complete(caller, result))
        }
        // The box keeps this operation out of the future of the guest.
        Pending::Random(buffer) => {
            alloc::boxed::Box::pin(super::random::complete(caller, buffer)).await
        }
    }
}
