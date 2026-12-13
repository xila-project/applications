//! The `host.xila_task_metrics` import: task and executor activity for guests.
//!
//! The guest passes a header and two record buffers in its own memory. The host
//! writes the fixed-size records of `xila_task_metrics` in little-endian order.
//! Sampling is asynchronous, so the call suspends the guest.
//!
//! The sampler does not depend on an engine. An engine adapter starts the call,
//! stops the guest, and completes the request before the guest resumes.
//!
//! Without the `task_metrics` feature, the Wasmi import returns
//! `STATUS_UNAVAILABLE` and the WAMR host does not register the import.

#[cfg(feature = "task_metrics")]
mod sampling;
#[cfg(all(
    feature = "task_metrics",
    feature = "engine_wamr",
    not(target_arch = "wasm32")
))]
pub(super) mod wamr_adapter;
#[cfg(feature = "engine_wasmi")]
mod wasmi_adapter;

#[cfg(feature = "task_metrics")]
pub(super) use sampling::Request;
#[cfg(feature = "task_metrics")]
pub use sampling::{DEFAULT_TASK_METRICS_INTERVAL_MILLISECONDS, TaskMetricsState};
#[cfg(feature = "engine_wasmi")]
pub use wasmi_adapter::add_task_metrics_to_linker;
