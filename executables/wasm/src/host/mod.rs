mod engine;
mod error;
mod executable;
pub mod execution;
#[cfg(feature = "graphics")]
pub mod graphics;
pub mod integrity;
mod limits;
mod linear_memory;
mod main;
mod metrics_call;
mod registrable;
mod store;
pub mod translation;
mod wasi;

pub use engine::{Translation, configuration as engine_configuration};
pub use executable::*;
pub use limits::{DEFAULT_MEMORY_LIMIT, DEFAULT_SOURCE_LIMIT, DEFAULT_TABLE_ELEMENT_LIMIT, Limit};
pub use main::{LaunchOptions, execute_with_control, execute_with_options};
pub use metrics_call::add_task_metrics_to_linker;
#[cfg(feature = "task_metrics")]
pub use metrics_call::{DEFAULT_TASK_METRICS_INTERVAL_MILLISECONDS, TaskMetricsState};
pub use store::GlobalStore;
pub use wasi::WasiContext;
pub use wasi::register::add_wasi_to_linker;

use embassy_sync::waitqueue::AtomicWaker;
use portable_atomic::{AtomicBool, Ordering};

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Maximum wait between checks of `SHUTDOWN_REQUESTED` on standard native hosts.
///
/// POSIX signal handlers call [`request_shutdown`] and cannot safely wake an
/// async task across executors, so native waits re-check the flag at this
/// interval.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub(crate) const SHUTDOWN_POLL_INTERVAL: core::time::Duration =
    core::time::Duration::from_millis(100);

/// Request cooperative cancellation of the currently executing native WASM guest.
///
/// This only sets an atomic flag so it remains safe to call from a POSIX
/// signal handler. Standard native hosts re-check the flag every 100
/// milliseconds while waiting; embedded and browser hosts have no process-wide
/// signal broadcast and rely on [`ExecutionControl::request_stop`] or task
/// signals instead.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub fn request_shutdown() {
    SHUTDOWN_REQUESTED.store(true, Ordering::Relaxed);
}

/// Clear a prior native shutdown request before starting a new guest.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub fn clear_shutdown_request() {
    SHUTDOWN_REQUESTED.store(false, Ordering::Relaxed);
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub(crate) fn shutdown_requested() -> bool {
    SHUTDOWN_REQUESTED.load(Ordering::Relaxed)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub(crate) const fn shutdown_requested() -> bool {
    false
}

/// A monotonic cancellation token owned by one execution, suitable for hot reload.
/// Clone the Arc before launching to retain a supervisor handle.
pub struct ExecutionControl {
    stopped: AtomicBool,
    waker: AtomicWaker,
}
impl Default for ExecutionControl {
    fn default() -> Self {
        Self::new()
    }
}
impl ExecutionControl {
    pub const fn new() -> Self {
        Self {
            stopped: AtomicBool::new(false),
            waker: AtomicWaker::new(),
        }
    }
    pub fn request_stop(&self) {
        self.stopped.store(true, Ordering::Release);
        self.waker.wake();
    }
    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
    pub(crate) fn register_waker(&self, waker: &core::task::Waker) {
        self.waker.register(waker);
    }
}

#[cfg(test)]
mod control_tests {
    use super::ExecutionControl;
    #[test]
    fn cancellation_is_per_instance_and_monotonic() {
        let first = portable_atomic_util::Arc::new(ExecutionControl::new());
        let second = ExecutionControl::new();
        let handle = first.clone();
        handle.request_stop();
        assert!(first.is_stopped());
        assert!(!second.is_stopped());
        drop(handle);
        assert!(first.is_stopped());
    }
}
