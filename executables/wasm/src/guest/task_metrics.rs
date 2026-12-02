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
    ExecutorRecord, FULL_LOAD, IDLE_UNMEASURED, NO_EXECUTOR, SnapshotHeader, TaskRecord,
    executor_load, executor_loads, task_shares, total_load,
};
use xila_task_metrics::{STATUS_SUCCESS, STATUS_UNAVAILABLE};

/// Why the host gave no sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// This system does not collect task metrics.
    Unavailable,
    /// The host refused the call with this status.
    Host(i32),
}

/// Samples the counters of the executors and tasks.
///
/// The host fills each buffer with as many records as it holds, executors in
/// no particular order and tasks in identifier order, and leaves the other
/// entries unchanged. The header counts all executors and tasks, so a count
/// above a buffer length means that records are missing. An empty buffer is
/// valid. On error the buffers are unchanged.
pub fn read(
    executors: &mut [ExecutorRecord],
    tasks: &mut [TaskRecord],
) -> Result<SnapshotHeader, Error> {
    #[link(wasm_import_module = "host")]
    unsafe extern "C" {
        fn xila_task_metrics(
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
        status => Err(Error::Host(status)),
    }
}
