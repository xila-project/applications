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
/// Host call status: a rate limit, contention or a full heap prevented a sample.
/// No output changed.
pub const STATUS_BUSY: i32 = 4;
/// Host call status: the host does not write the record version that the guest
/// asks for. No output changed.
pub const STATUS_UNSUPPORTED_VERSION: i32 = 5;
/// Maximum number of executor records the host writes per call.
pub const EXECUTOR_RECORD_LIMIT: usize = 4;
/// Maximum number of task records the host writes per call.
pub const TASK_RECORD_LIMIT: usize = 32;

/// Version of the snapshot header and record layouts.
pub const RECORD_VERSION: u64 = 1;

/// Description of one sample.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SnapshotHeader {
    /// Clock value of the sample. Divide task differences by its differences.
    pub timestamp_nanoseconds: u64,
    /// Number of executors of the system. It can exceed the buffer capacity.
    pub executor_count: u32,
    /// Number of registered tasks. It can exceed the buffer capacity.
    /// Zero reports that per-task records are withheld or there are no tasks.
    pub task_count: u32,
    /// Version of this header and the records. The current version is [`RECORD_VERSION`].
    pub record_version: u64,
}

/// Cumulative counters of one executor.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExecutorRecord {
    /// Opaque identifier stable while the executor appears in consecutive host samples.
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
    /// Core task identifier. Pair it with the generation to identify one registration.
    pub identifier: u32,
    /// Reserved. The host writes zero.
    pub reserved: u32,
    /// Registration generation. It distinguishes registrations that reuse an identifier.
    pub generation: u64,
    /// [`ExecutorRecord::executor`] of the task, or [`NO_EXECUTOR`].
    pub executor: u64,
}

// The records are a binary interface: no padding, no change of size.
const _: () = assert!(size_of::<SnapshotHeader>() == 24);
const _: () = assert!(size_of::<ExecutorRecord>() == 32);
const _: () = assert!(size_of::<TaskRecord>() == 32);
