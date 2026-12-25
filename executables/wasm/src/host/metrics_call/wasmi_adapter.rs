//! The Wasmi adapter of the task metrics import. `execution::resume_call`
//! completes the suspended call.

use wasmi::{Caller, Linker};

use crate::host::{store::GlobalStore, translation::WasmUsize};

#[cfg(feature = "task_metrics")]
fn call(
    mut caller: Caller<'_, GlobalStore>,
    record_version: u32,
    header: WasmUsize,
    executors: WasmUsize,
    executor_capacity: WasmUsize,
    tasks: WasmUsize,
    task_capacity: WasmUsize,
) -> Result<i32, wasmi::Error> {
    use super::Request;
    use crate::host::{
        execution::{PendingCall, Suspend},
        translation::{GuestMemory, get_memory},
    };

    let Some(memory) = get_memory(&caller) else {
        return Ok(xila_task_metrics::STATUS_INVALID_MEMORY);
    };
    let (bytes, data) = memory.data_and_store_mut(&mut caller);
    let request = match Request::start(
        &data.task_metrics,
        &GuestMemory::new(bytes),
        record_version,
        [header, executors, executor_capacity, tasks, task_capacity],
    ) {
        Ok(request) => request,
        Err(status) => return Ok(status),
    };
    caller.data_mut().pending = Some(PendingCall::TaskMetrics { request, memory });
    Err(wasmi::Error::host(Suspend))
}

#[cfg(not(feature = "task_metrics"))]
fn call(
    _: Caller<'_, GlobalStore>,
    _: u32,
    _: WasmUsize,
    _: WasmUsize,
    _: WasmUsize,
    _: WasmUsize,
    _: WasmUsize,
) -> i32 {
    xila_task_metrics::STATUS_UNAVAILABLE
}

/// Adds the task metrics import to `linker`. With sampling enabled,
/// [`crate::execution::run`] serves the suspended call.
pub fn add_task_metrics_to_linker(
    linker: &mut Linker<GlobalStore>,
) -> crate::host::error::Result<()> {
    linker.func_wrap("xila_v1", "task_metrics", call)?;
    Ok(())
}
