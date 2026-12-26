use crate::host::wasi::WasiContext;

pub struct GlobalStore {
    /// Allocation and growth limits enforced by Wasmi.
    pub resource_limits: wasmi::StoreLimits,
    pub control: portable_atomic_util::Arc<super::ExecutionControl>,
    pub context: &'static xila::executable::ExecutableContext,
    pub wasi: WasiContext,
    #[cfg(feature = "task_metrics")]
    pub task_metrics: super::TaskMetricsState,
    pub pending: Option<super::execution::PendingCall>,
    #[cfg(feature = "graphics")]
    pub graphics: super::graphics::GraphicsState,
}
