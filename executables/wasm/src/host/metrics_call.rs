//! The `host.xila_task_metrics` import: task and executor activity for guests.
//!
//! The guest passes a header and two record buffers in its own memory. The host
//! writes the fixed-size records of `xila_task_metrics` in little-endian order.
//! Sampling is asynchronous, so the call suspends the guest.

use alloc::vec::Vec;

use wasmi::{Caller, Linker};
use xila::task::metrics::MetricsSnapshot;
use xila_task_metrics::{
    ExecutorRecord, IDLE_UNMEASURED, NO_EXECUTOR, STATUS_INVALID_MEMORY, STATUS_SUCCESS,
    STATUS_UNAVAILABLE, SnapshotHeader, TaskRecord,
};

use crate::host::{
    execution::{PendingCall, Suspend},
    store::GlobalStore,
    translation::{GuestMemory, GuestSlice, WasmUsize, borrow_memory, get_memory},
};

/// The executors that one guest has seen.
///
/// Core identifies an executor by an address of the host. Guests are untrusted,
/// so they get the position of the executor in this list. It stays the same for
/// the life of the guest and grows only when a new executor appears.
#[derive(Debug, Default)]
pub struct ExecutorIdentifiers(Vec<usize>);

impl ExecutorIdentifiers {
    fn identifier(&mut self, executor: usize) -> u64 {
        let position = self.0.iter().position(|known| *known == executor);
        position.unwrap_or_else(|| {
            self.0.push(executor);
            self.0.len() - 1
        }) as u64
    }
}

/// The checked output ranges of one call.
#[derive(Clone, Copy)]
pub struct Request {
    header: GuestSlice<u8>,
    executors: GuestSlice<u8>,
    tasks: GuestSlice<u8>,
}

impl Request {
    /// Checks every output range, so that a bad one fails before any work.
    fn prepare(
        memory: &GuestMemory<'_>,
        header: WasmUsize,
        executors: WasmUsize,
        executor_capacity: WasmUsize,
        tasks: WasmUsize,
        task_capacity: WasmUsize,
    ) -> Option<Self> {
        let range = |offset: WasmUsize, count: WasmUsize, size: usize| {
            let length = count.checked_mul(WasmUsize::try_from(size).ok()?)?;
            let range = GuestSlice::<u8>::new(offset, length);
            memory.validate_slice(range)?;
            Some(range)
        };
        Some(Self {
            header: range(header, 1, size_of::<SnapshotHeader>())?,
            executors: range(executors, executor_capacity, size_of::<ExecutorRecord>())?,
            tasks: range(tasks, task_capacity, size_of::<TaskRecord>())?,
        })
    }

    /// Writes `snapshot` into guest memory and returns the status of the call.
    /// Each buffer receives as many records as it holds; the header counts all
    /// of them. Nothing is written unless the status is success.
    pub(crate) fn complete(
        &self,
        memory: &mut GuestMemory<'_>,
        identifiers: &mut ExecutorIdentifiers,
        snapshot: Option<&MetricsSnapshot>,
    ) -> i32 {
        let Some(snapshot) = snapshot else {
            return STATUS_UNAVAILABLE;
        };
        match self.write(memory, identifiers, snapshot) {
            Some(()) => STATUS_SUCCESS,
            None => STATUS_INVALID_MEMORY,
        }
    }

    fn write(
        &self,
        memory: &mut GuestMemory<'_>,
        identifiers: &mut ExecutorIdentifiers,
        snapshot: &MetricsSnapshot,
    ) -> Option<()> {
        let header = memory.bytes_mut(self.header)?;
        let count = |count: usize| u32::try_from(count).unwrap_or(u32::MAX).to_le_bytes();
        header[0..8].copy_from_slice(&snapshot.timestamp_nanoseconds.to_le_bytes());
        header[8..12].copy_from_slice(&count(snapshot.executors.len()));
        header[12..16].copy_from_slice(&count(snapshot.tasks.len()));

        // A buffer of zero records has no bytes, and may have a null offset.
        if !self.executors.is_empty() {
            let records = memory
                .bytes_mut(self.executors)?
                .chunks_exact_mut(size_of::<ExecutorRecord>());
            for (record, executor) in records.zip(&snapshot.executors) {
                let idle = executor.idle_nanoseconds.unwrap_or(IDLE_UNMEASURED);
                let identifier = identifiers.identifier(executor.executor);
                record[0..8].copy_from_slice(&identifier.to_le_bytes());
                record[8..16].copy_from_slice(&executor.busy_nanoseconds.to_le_bytes());
                record[16..24].copy_from_slice(&idle.to_le_bytes());
                record[24..32].copy_from_slice(&executor.timestamp_nanoseconds.to_le_bytes());
            }
        }
        if !self.tasks.is_empty() {
            let records = memory
                .bytes_mut(self.tasks)?
                .chunks_exact_mut(size_of::<TaskRecord>());
            for (record, task) in records.zip(&snapshot.tasks) {
                let executor = task
                    .executor
                    .map_or(NO_EXECUTOR, |executor| identifiers.identifier(executor));
                // 16 bits wide on 32-bit hosts and 32 bits wide on 64-bit hosts.
                let identifier = usize::from(task.identifier) as u32;
                record[0..8].copy_from_slice(&task.busy_nanoseconds.to_le_bytes());
                record[8..12].copy_from_slice(&identifier.to_le_bytes());
                record[12..16].copy_from_slice(&(task.generation as u32).to_le_bytes());
                record[16..24].copy_from_slice(&executor.to_le_bytes());
            }
        }
        Some(())
    }
}

fn call(
    mut caller: Caller<'_, GlobalStore>,
    header: WasmUsize,
    executors: WasmUsize,
    executor_capacity: WasmUsize,
    tasks: WasmUsize,
    task_capacity: WasmUsize,
) -> Result<i32, wasmi::Error> {
    // A constant: a host without metrics does not link the sampling code.
    if !xila::task::metrics::ENABLED {
        return Ok(STATUS_UNAVAILABLE);
    }
    let Some(memory) = get_memory(&caller) else {
        return Ok(STATUS_INVALID_MEMORY);
    };
    let Some(request) = Request::prepare(
        &borrow_memory(&memory, &mut caller),
        header,
        executors,
        executor_capacity,
        tasks,
        task_capacity,
    ) else {
        return Ok(STATUS_INVALID_MEMORY);
    };
    caller.data_mut().pending = Some(PendingCall::TaskMetrics { request, memory });
    Err(wasmi::Error::host(Suspend))
}

/// Adds the task metrics import to `linker`. [`crate::execution::run`] serves
/// the suspended call.
pub fn add_task_metrics_to_linker(
    linker: &mut Linker<GlobalStore>,
) -> crate::host::error::Result<()> {
    linker.func_wrap("host", "xila_task_metrics", call)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{string::String, vec};
    use xila::task::{
        TaskIdentifier,
        metrics::{ExecutorMetrics, TaskMetrics},
    };

    const HEADER: WasmUsize = 8;
    const EXECUTORS: WasmUsize = 24;
    const TASKS: WasmUsize = 88;

    fn executor(executor: usize, idle: Option<u64>) -> ExecutorMetrics {
        ExecutorMetrics {
            spawner: 0,
            executor,
            polls: 1,
            busy_nanoseconds: 10,
            idle_nanoseconds: idle,
            started_nanoseconds: 0,
            timestamp_nanoseconds: 20,
        }
    }

    fn task(identifier: usize, executor: Option<usize>) -> TaskMetrics {
        TaskMetrics {
            identifier: TaskIdentifier::from(identifier),
            generation: (1 << 32) + 5,
            name: String::from("task"),
            spawner: 0,
            executor,
            polls: 1,
            busy_nanoseconds: 30,
            longest_poll_nanoseconds: 30,
        }
    }

    fn snapshot() -> MetricsSnapshot {
        MetricsSnapshot {
            timestamp_nanoseconds: 99,
            executors: vec![executor(0xdead_0000, Some(4)), executor(0xbeef_0000, None)],
            tasks: vec![task(1, Some(0xbeef_0000)), task(2, None)],
        }
    }

    fn word(bytes: &[u8], offset: usize) -> u64 {
        u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
    }

    fn half(bytes: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    #[test]
    fn writes_records_with_opaque_executor_identifiers() {
        let mut bytes = [0u8; 160];
        let mut memory = GuestMemory::new(&mut bytes);
        let request = Request::prepare(&memory, HEADER, EXECUTORS, 2, TASKS, 3).unwrap();
        let mut identifiers = ExecutorIdentifiers::default();
        let mut sample = snapshot();
        assert_eq!(
            request.complete(&mut memory, &mut identifiers, Some(&sample)),
            STATUS_SUCCESS
        );
        // The same executor keeps its identifier when the order changes.
        sample.executors.reverse();
        assert_eq!(
            request.complete(&mut memory, &mut identifiers, Some(&sample)),
            STATUS_SUCCESS
        );
        assert_eq!(identifiers.0, [0xdead_0000, 0xbeef_0000]);
        assert_eq!(word(&bytes, 8), 99);
        assert_eq!((half(&bytes, 16), half(&bytes, 20)), (2, 2));
        let record =
            |offset: usize| [0, 8, 16, 24].map(|field: usize| word(&bytes, offset + field));
        assert_eq!(record(24), [1, 10, IDLE_UNMEASURED, 20]);
        assert_eq!(record(56), [0, 10, 4, 20]);
        assert_eq!(word(&bytes, 88), 30);
        assert_eq!((half(&bytes, 96), half(&bytes, 100)), (1, 5));
        assert_eq!(word(&bytes, 104), 1);
        assert_eq!(word(&bytes, 128), NO_EXECUTOR);
        // The third task record has no task.
        assert!(bytes[136..].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn short_buffers_receive_the_first_records_and_the_full_counts() {
        let mut bytes = [0xaau8; 160];
        let mut memory = GuestMemory::new(&mut bytes);
        let request = Request::prepare(&memory, HEADER, EXECUTORS, 1, 0, 0).unwrap();
        assert_eq!(
            request.complete(&mut memory, &mut Default::default(), Some(&snapshot())),
            STATUS_SUCCESS
        );
        assert_eq!((half(&bytes, 16), half(&bytes, 20)), (2, 2));
        assert!(bytes[56..].iter().all(|byte| *byte == 0xaa));
    }

    #[test]
    fn missing_metrics_are_unavailable_and_write_nothing() {
        let mut bytes = [0xaau8; 160];
        let mut memory = GuestMemory::new(&mut bytes);
        let request = Request::prepare(&memory, HEADER, EXECUTORS, 2, TASKS, 3).unwrap();
        assert_eq!(
            request.complete(&mut memory, &mut Default::default(), None),
            STATUS_UNAVAILABLE
        );
        assert!(bytes.iter().all(|byte| *byte == 0xaa));
    }

    #[test]
    fn rejects_ranges_outside_guest_memory() {
        let mut bytes = [0u8; 160];
        let memory = GuestMemory::new(&mut bytes);
        let prepare = |header, executors, executor_capacity, tasks, task_capacity| {
            Request::prepare(
                &memory,
                header,
                executors,
                executor_capacity,
                tasks,
                task_capacity,
            )
            .is_some()
        };
        assert!(prepare(HEADER, 0, 0, 0, 0));
        assert!(!prepare(0, 0, 0, 0, 0));
        assert!(!prepare(150, 0, 0, 0, 0));
        assert!(!prepare(HEADER, EXECUTORS, 5, 0, 0));
        assert!(!prepare(HEADER, 0, 1, 0, 0));
        assert!(!prepare(HEADER, 0, 0, TASKS, 4));
        assert!(!prepare(HEADER, EXECUTORS, WasmUsize::MAX, 0, 0));
    }
}
