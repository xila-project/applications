/// The load of an executor or a task that is busy for the whole window.
pub const FULL_LOAD: u16 = 1000;

/// [`ExecutorRecord::idle_nanoseconds`] of an executor whose platform does not
/// measure idle time.
pub const IDLE_UNMEASURED: u64 = u64::MAX;

/// [`TaskRecord::executor`] of a task with no executor identifier in the sample.
pub const NO_EXECUTOR: u64 = u64::MAX;

/// Host call status: the host wrote the records.
pub const STATUS_SUCCESS: i32 = 0;
/// Host call status: an output range is invalid or overlaps another one.
pub const STATUS_INVALID_MEMORY: i32 = 2;
/// Host call status: this system does not collect task metrics.
pub const STATUS_UNAVAILABLE: i32 = 3;
/// Host call status: a sample is temporarily unavailable. Retry later.
pub const STATUS_BUSY: i32 = 4;
/// Maximum number of executor records the host writes per call.
pub const EXECUTOR_RECORD_LIMIT: usize = 4;
/// Maximum number of task records the host writes per call.
pub const TASK_RECORD_LIMIT: usize = 32;

/// Description of one sample.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SnapshotHeader {
    /// Clock value of the sample. Divide task differences by its differences.
    pub timestamp_nanoseconds: u64,
    /// Number of executors of the system. It can exceed the buffer capacity.
    pub executor_count: u32,
    /// Number of registered tasks. It can exceed the buffer capacity.
    pub task_count: u32,
}

/// Cumulative counters of one executor.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExecutorRecord {
    /// Identifies the executor from one sample to the next.
    pub executor: u64,
    /// Time spent in task polls.
    pub busy_nanoseconds: u64,
    /// Time spent waiting for work, or [`IDLE_UNMEASURED`].
    pub idle_nanoseconds: u64,
    /// Clock value at which the host read these counters.
    pub timestamp_nanoseconds: u64,
}

/// Cumulative counters of one task.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TaskRecord {
    /// Time spent in completed polls of the task.
    pub busy_nanoseconds: u64,
    /// Task identifier.
    pub identifier: u32,
    /// Low 32 bits of the registration generation. It distinguishes tasks that
    /// reuse the same identifier.
    pub generation: u32,
    /// [`ExecutorRecord::executor`] of the task, or [`NO_EXECUTOR`].
    pub executor: u64,
}

// The records are a binary interface: no padding, no change of size.
const _: () = assert!(size_of::<SnapshotHeader>() == 16);
const _: () = assert!(size_of::<ExecutorRecord>() == 32);
const _: () = assert!(size_of::<TaskRecord>() == 24);
