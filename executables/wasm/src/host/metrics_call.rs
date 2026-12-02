//! The `host.xila_task_metrics` import: task and executor activity for guests.
//!
//! The guest passes a header and two record buffers in its own memory. The host
//! writes the fixed-size records of `xila_task_metrics` in little-endian order.
//! Sampling is asynchronous, so the call suspends the guest.

#[cfg(feature = "task_metrics")]
mod sampling;

use wasmi::Linker;

use super::store::GlobalStore;

#[cfg(feature = "task_metrics")]
pub(super) use sampling::Request;
#[cfg(feature = "task_metrics")]
use sampling::call;
#[cfg(feature = "task_metrics")]
pub use sampling::{DEFAULT_TASK_METRICS_INTERVAL_MILLISECONDS, TaskMetricsState};

#[cfg(not(feature = "task_metrics"))]
fn call(
    _: wasmi::Caller<'_, GlobalStore>,
    _: super::translation::WasmUsize,
    _: super::translation::WasmUsize,
    _: super::translation::WasmUsize,
    _: super::translation::WasmUsize,
    _: super::translation::WasmUsize,
) -> i32 {
    xila_task_metrics::STATUS_UNAVAILABLE
}

/// Adds the task metrics import to `linker`. With sampling enabled,
/// [`crate::execution::run`] serves the suspended call.
pub fn add_task_metrics_to_linker(
    linker: &mut Linker<GlobalStore>,
) -> crate::host::error::Result<()> {
    linker.func_wrap("host", "xila_task_metrics", call)?;
    Ok(())
}
