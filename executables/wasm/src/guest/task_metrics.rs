//! Task and executor activity of the system.
//!
//! Read two samples some time apart, then compute loads from their difference
//! with [`executor_loads`], [`total_load`] and [`task_shares`]. The guest owns
//! the record buffers; the host allocates nothing for the guest.
//!
//! ```ignore
//! use wasm::task_metrics::{self, ExecutorRecord};
//!
//! let mut previous = [ExecutorRecord::default(); 2];
//! let header = task_metrics::read(&mut previous, &mut [])?;
//! // `header.executor_count` records are valid, at most the buffer length.
//! ```

pub use xila_task_metrics::{
    EXECUTOR_RECORD_LIMIT, ExecutorRecord, FULL_LOAD, IDLE_UNMEASURED, NO_EXECUTOR, RECORD_VERSION,
    SnapshotHeader, TASK_RECORD_LIMIT, TaskRecord, executor_load, executor_loads, task_shares,
    total_load,
};
use xila_task_metrics::{STATUS_BUSY, STATUS_SUCCESS, STATUS_UNAVAILABLE};

/// Why the host gave no sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// This system does not collect task metrics.
    Unavailable,
    /// A rate limit, contention or a full host heap prevented a sample. Retry
    /// later.
    Busy,
    /// The host refused the call with this status.
    Host(i32),
}

/// Samples the counters of the executors and tasks.
///
/// Every guest can read executor totals. A trusted launcher can grant access
/// to per-task counters. Without the grant the host reports zero tasks and
/// leaves the task buffer unchanged.
///
/// Each buffer receives the smallest of its length, the header count and its
/// record limit ([`EXECUTOR_RECORD_LIMIT`] or [`TASK_RECORD_LIMIT`]). Tasks appear
/// in identifier order. Empty buffers are valid. The call asks for the records
/// of [`RECORD_VERSION`]. A host that cannot write this version refuses the
/// call with [`Error::Host`].
///
/// The default minimum interval is one second per guest. The board limits
/// total sampling attempts across guests. On [`Error::Busy`] or any other
/// host error, the host leaves every output unchanged.
pub fn read(
    executors: &mut [ExecutorRecord],
    tasks: &mut [TaskRecord],
) -> Result<SnapshotHeader, Error> {
    #[link(wasm_import_module = "xila_v1")]
    unsafe extern "C" {
        #[link_name = "task_metrics"]
        fn xila_task_metrics(
            record_version: u32,
            header: *mut SnapshotHeader,
            executors: *mut ExecutorRecord,
            executor_capacity: usize,
            tasks: *mut TaskRecord,
            task_capacity: usize,
        ) -> i32;
    }

    let mut header = SnapshotHeader::default();
    // SAFETY: each pointer is valid for writes of the given number of records
    // for the whole call. The records are plain integers without padding, so
    // every byte pattern that the host writes is a valid value.
    let status = unsafe {
        xila_task_metrics(
            RECORD_VERSION as u32,
            &mut header,
            executors.as_mut_ptr(),
            executors.len(),
            tasks.as_mut_ptr(),
            tasks.len(),
        )
    };
    match status {
        STATUS_SUCCESS => Ok(header),
        STATUS_UNAVAILABLE => Err(Error::Unavailable),
        STATUS_BUSY => Err(Error::Busy),
        status => Err(Error::Host(status)),
    }
}
