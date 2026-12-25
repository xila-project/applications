//! The WAMR adapter of the task metrics import.
//!
//! The import stops the guest and returns a placeholder result. On resume, the
//! engine completes the request. Then it replaces the placeholder with the
//! status, as for a WASI call that waits (`wasi::wamr_adapter`).

use core::num::NonZeroU32;

use wamr_rust_sdk::interpreter::{Arguments, Call, Caller, Error, Instance};
use xila_task_metrics::STATUS_INVALID_MEMORY;

use super::{Request, TaskMetricsState};
use crate::host::{
    error::Result,
    translation::{GuestMemory, WasmUsize},
    wamr::State as HostState,
};

/// The task metrics of one guest.
#[derive(Default)]
pub(crate) struct State {
    /// The launcher sets the policy before the guest runs.
    pub native: TaskMetricsState,
    /// The request of the call that waits, from its import until the resume.
    pub pending: Option<Request>,
}

pub(crate) fn call(mut caller: Caller<'_, HostState>, arguments: Arguments<'_>) -> i32 {
    // The signature of the import gives six `i32`, so the reads cannot fail.
    let argument = |index| arguments.i32(index).unwrap_or_default() as u32;
    let record_version = argument(0);
    let arguments = core::array::from_fn(|index| WasmUsize::from(argument(index + 1)));
    let Some((state, bytes)) = caller.data_and_memory() else {
        return STATUS_INVALID_MEMORY;
    };
    let request = match Request::start(
        &state.task_metrics.native,
        &GuestMemory::new(bytes),
        record_version,
        arguments,
    ) {
        Ok(request) => request,
        Err(status) => return status,
    };
    if state.in_start_function {
        caller.trap(c"task metrics cannot wait in the start function on WAMR");
        return 0;
    }
    state.task_metrics.pending = Some(request);
    caller.suspend();
    // A placeholder. The resume replaces it with the status.
    0
}

/// Completes a suspended call, then resumes the guest with its status.
pub(crate) async fn resume(
    instance: &mut Instance<'_, '_, HostState>,
    request: Request,
    budget: NonZeroU32,
) -> Result<core::result::Result<Call, Error>> {
    // A sample costs more than the budget of the call: let other tasks run
    // however often the guest asks.
    xila::task::yield_now().await;
    instance.data().stop().check()?;
    let manager = instance.data().context.task_manager;
    let status = instance
        .data_and_memory()
        .map_or(STATUS_INVALID_MEMORY, |(state, bytes)| {
            request.complete(
                &mut state.task_metrics.native,
                manager,
                &mut GuestMemory::new(bytes),
            )
        });
    instance.data().stop().check()?;
    Ok(instance.resume_with_result(status, budget))
}
