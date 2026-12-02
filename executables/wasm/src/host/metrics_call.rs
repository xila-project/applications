//! The `host.xila_task_metrics` import: task and executor activity for guests.
//!
//! The guest passes a header and two record buffers in its own memory. The host
//! writes the fixed-size records of `xila_task_metrics` in little-endian order.
//! Sampling is asynchronous, so the call suspends the guest.

use core::time::Duration;

use embassy_sync::{
    blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex, once_lock::OnceLock,
};
use wasmi::{Caller, Linker};
use xila::task::{
    Manager,
    metrics::{ExecutorMetrics, ExecutorMetricsSlot, MetricsError, MetricsSample, TaskMetrics},
};
use xila_task_metrics::{
    EXECUTOR_RECORD_LIMIT, ExecutorRecord, IDLE_UNMEASURED, NO_EXECUTOR, STATUS_BUSY,
    STATUS_INVALID_MEMORY, STATUS_SUCCESS, STATUS_UNAVAILABLE, SnapshotHeader, TASK_RECORD_LIMIT,
    TaskRecord,
};

use crate::host::{
    execution::{PendingCall, Suspend},
    store::GlobalStore,
    translation::{GuestMemory, GuestSlice, WasmUsize, borrow_memory, get_memory},
};

const MINIMUM_INTERVAL: Duration = Duration::from_millis(50);

/// Executor addresses stay on the host. An identifier stays stable while the
/// executor is present in consecutive samples. Reuse a slot with a new identifier.
#[derive(Default)]
struct ExecutorIdentifiers {
    entries: [Option<(usize, u64)>; EXECUTOR_RECORD_LIMIT],
    next: u64,
}

impl ExecutorIdentifiers {
    fn update(&mut self, executors: impl Iterator<Item = usize> + Clone) {
        for entry in &mut self.entries {
            if entry.is_some_and(|(address, _)| !executors.clone().any(|value| value == address)) {
                *entry = None;
            }
        }
        for address in executors {
            if self.identifier(address) == NO_EXECUTOR
                && let Some(entry) = self.entries.iter_mut().find(|entry| entry.is_none())
            {
                *entry = Some((address, self.next));
                self.next += 1;
            }
        }
    }

    fn identifier(&self, executor: usize) -> u64 {
        self.entries
            .iter()
            .flatten()
            .find_map(|&(address, identifier)| (executor == address).then_some(identifier))
            .unwrap_or(NO_EXECUTOR)
    }
}

#[derive(Default)]
struct Cache {
    last: Option<(Duration, Result<MetricsSample, MetricsError>)>,
    executors: [ExecutorMetricsSlot; EXECUTOR_RECORD_LIMIT],
    tasks: [TaskMetrics; TASK_RECORD_LIMIT],
    identifiers: ExecutorIdentifiers,
}

impl Cache {
    fn sample(
        &mut self,
        now: Duration,
        read: impl FnOnce(
            &mut [ExecutorMetricsSlot],
            &mut [TaskMetrics],
        ) -> Result<MetricsSample, MetricsError>,
    ) -> Result<MetricsSample, MetricsError> {
        if let Some((time, result)) = self.last
            && now.saturating_sub(time) < MINIMUM_INTERVAL
        {
            return result;
        }
        let result = read(&mut self.executors, &mut self.tasks);
        self.last = Some((now, result));
        if let Ok(sample) = result {
            self.identifiers.update(
                self.executors[..sample.executor_count.min(self.executors.len())]
                    .iter()
                    .filter_map(ExecutorMetricsSlot::metrics)
                    .map(|executor| executor.executor),
            );
        }
        result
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
            Some(GuestSlice::<u8>::new(offset, length))
        };
        let header = range(header, 1, size_of::<SnapshotHeader>())?;
        let executors = range(executors, executor_capacity, size_of::<ExecutorRecord>())?;
        let tasks = range(tasks, task_capacity, size_of::<TaskRecord>())?;
        let overlaps = |first: GuestSlice<u8>, second: GuestSlice<u8>| {
            if first.is_empty() || second.is_empty() {
                return false;
            }
            if first.offset() <= second.offset() {
                second.offset() - first.offset() < first.len()
            } else {
                first.offset() - second.offset() < second.len()
            }
        };
        if overlaps(header, executors) || overlaps(header, tasks) || overlaps(executors, tasks) {
            return None;
        }
        let request = Self {
            header,
            executors,
            tasks,
        };
        request.valid_in(memory).then_some(request)
    }

    fn valid_in(&self, memory: &GuestMemory<'_>) -> bool {
        [self.header, self.executors, self.tasks]
            .into_iter()
            .all(|range| memory.validate_slice(range).is_some())
    }

    pub(crate) fn complete(
        &self,
        manager: &Manager,
        now: Duration,
        memory: &mut GuestMemory<'_>,
    ) -> i32 {
        // Guard the cache here as well as at the call site so an archive
        // built without metrics does not reserve the storage.
        if !xila::task::metrics::ENABLED {
            return STATUS_UNAVAILABLE;
        }
        if !self.valid_in(memory) {
            return STATUS_INVALID_MEMORY;
        }
        // Lock the cache without holding a critical section during sampling.
        static CACHE: OnceLock<Mutex<CriticalSectionRawMutex, Cache>> = OnceLock::new();
        let cache = CACHE.get_or_init(|| Mutex::new(Cache::default()));
        let Ok(mut cache) = cache.try_lock() else {
            return STATUS_BUSY;
        };
        let sample = match cache.sample(now, |executors, tasks| {
            manager.sample_metrics(executors, tasks)
        }) {
            Ok(sample) => sample,
            Err(MetricsError::Busy) => return STATUS_BUSY,
            Err(MetricsError::Unavailable) => return STATUS_UNAVAILABLE,
        };
        let executors = cache.executors[..sample.executor_count.min(cache.executors.len())]
            .iter()
            .filter_map(ExecutorMetricsSlot::metrics);
        let tasks = &cache.tasks[..sample.task_count.min(cache.tasks.len())];
        match self.write(memory, &cache.identifiers, sample, executors, tasks) {
            Some(()) => STATUS_SUCCESS,
            None => STATUS_INVALID_MEMORY,
        }
    }

    fn write<'a>(
        &self,
        memory: &mut GuestMemory<'_>,
        identifiers: &ExecutorIdentifiers,
        sample: MetricsSample,
        executors: impl Iterator<Item = &'a ExecutorMetrics>,
        tasks: &[TaskMetrics],
    ) -> Option<()> {
        let header = memory.bytes_mut(self.header)?;
        let count = |count: usize| u32::try_from(count).unwrap_or(u32::MAX).to_le_bytes();
        header[0..8].copy_from_slice(&sample.timestamp_nanoseconds.to_le_bytes());
        header[8..12].copy_from_slice(&count(sample.executor_count));
        header[12..16].copy_from_slice(&count(sample.task_count));

        // A buffer of zero records has no bytes, and may have a null offset.
        if !self.executors.is_empty() {
            let records = memory
                .bytes_mut(self.executors)?
                .chunks_exact_mut(size_of::<ExecutorRecord>());
            for (record, executor) in records.zip(executors) {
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
            for (record, task) in records.zip(tasks) {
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
    use xila::task::TaskIdentifier;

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
            spawner: 0,
            executor,
            polls: 1,
            busy_nanoseconds: 30,
            longest_poll_nanoseconds: 30,
        }
    }

    const SAMPLE: MetricsSample = MetricsSample {
        timestamp_nanoseconds: 99,
        executor_count: 2,
        task_count: 2,
    };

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
        identifiers.update([0xdead_0000, 0xbeef_0000].into_iter());
        let executors = [executor(0xbeef_0000, None), executor(0xdead_0000, Some(4))];
        let tasks = [task(1, Some(0xbeef_0000)), task(2, None)];
        identifiers.update(executors.iter().map(|executor| executor.executor));
        request
            .write(&mut memory, &identifiers, SAMPLE, executors.iter(), &tasks)
            .unwrap();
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
        let executors = [executor(0xdead_0000, None)];
        request
            .write(
                &mut memory,
                &Default::default(),
                SAMPLE,
                executors.iter(),
                &[],
            )
            .unwrap();
        assert_eq!((half(&bytes, 16), half(&bytes, 20)), (2, 2));
        assert!(bytes[56..].iter().all(|byte| *byte == 0xaa));
    }

    #[test]
    fn reuses_samples_and_limits_retries_after_busy() {
        let mut cache = Cache::default();
        assert_eq!(cache.sample(Duration::ZERO, |_, _| Ok(SAMPLE)), Ok(SAMPLE));
        let early = Duration::from_millis(49);
        assert_eq!(cache.sample(early, |_, _| unreachable!()), Ok(SAMPLE));
        assert_eq!(
            cache.sample(MINIMUM_INTERVAL, |_, _| Err(MetricsError::Busy)),
            Err(MetricsError::Busy)
        );
        assert_eq!(
            cache.sample(MINIMUM_INTERVAL + early, |_, _| unreachable!()),
            Err(MetricsError::Busy)
        );
        assert_eq!(
            cache.sample(MINIMUM_INTERVAL * 2, |_, _| Ok(SAMPLE)),
            Ok(SAMPLE)
        );
    }

    #[test]
    fn overlapping_outputs_leave_all_buffers_unchanged() {
        let mut bytes = [0xaa; 160];
        let memory = GuestMemory::new(&mut bytes);
        for (executors, tasks) in [(16, TASKS), (EXECUTORS, 12), (EXECUTORS, 48)] {
            assert!(Request::prepare(&memory, HEADER, executors, 1, tasks, 1).is_none());
        }
        assert!(Request::prepare(&memory, HEADER, HEADER, 0, EXECUTORS, 1).is_some());
        assert_eq!(bytes, [0xaa; 160]);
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
