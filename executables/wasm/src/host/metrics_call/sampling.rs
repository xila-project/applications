use alloc::vec::Vec;

use embassy_sync::{
    blocking_mutex::raw::CriticalSectionRawMutex, mutex::Mutex, once_lock::OnceLock,
};
use embassy_time::{Duration, Instant};
use xila::task::{
    Manager,
    metrics::{ExecutorMetrics, ExecutorMetricsSlot, MetricsError, MetricsSample, TaskMetrics},
};
use xila_task_metrics::{
    EXECUTOR_RECORD_LIMIT, ExecutorRecord, IDLE_UNMEASURED, NO_EXECUTOR, RECORD_VERSION,
    STATUS_BUSY, STATUS_INVALID_MEMORY, STATUS_SUCCESS, STATUS_UNAVAILABLE,
    STATUS_UNSUPPORTED_VERSION, SnapshotHeader, TASK_RECORD_LIMIT, TaskRecord,
};

use crate::host::{
    LaunchOptions,
    translation::{GuestMemory, GuestSlice, WasmUsize},
};

/// Default minimum interval between successful samples for one guest.
pub const DEFAULT_TASK_METRICS_INTERVAL_MILLISECONDS: u32 = 1_000;

// At most 20 sampling attempts per second across the board, including Core errors.
const BOARD_INTERVAL: Duration = Duration::from_millis(50);

/// Per-instance access and rate state for the metrics import.
pub struct TaskMetricsState {
    allow_per_task: bool,
    interval: Duration,
    next_sample: Instant,
}

impl TaskMetricsState {
    /// Set the policy from trusted launch options.
    pub fn new(options: LaunchOptions) -> Self {
        Self {
            allow_per_task: options.allow_per_task_metrics,
            interval: Duration::from_millis(u64::from(options.task_metrics_interval_milliseconds)),
            next_sample: Instant::MIN,
        }
    }
}

impl Default for TaskMetricsState {
    fn default() -> Self {
        Self::new(LaunchOptions::default())
    }
}

struct ExecutorIdentity {
    address: usize,
    started: u64,
    identifier: u64,
}

impl ExecutorIdentity {
    const EMPTY: Self = Self {
        address: 0,
        started: 0,
        identifier: NO_EXECUTOR,
    };
}

/// Executor addresses stay on the host. A restart at the same address with
/// a different start time gets a new identifier.
struct ExecutorIdentifiers {
    entries: [ExecutorIdentity; EXECUTOR_RECORD_LIMIT],
    next: u64,
}

impl Default for ExecutorIdentifiers {
    fn default() -> Self {
        Self {
            entries: [const { ExecutorIdentity::EMPTY }; EXECUTOR_RECORD_LIMIT],
            next: 0,
        }
    }
}

impl ExecutorIdentifiers {
    fn update<'a>(&mut self, executors: impl Iterator<Item = &'a ExecutorMetrics> + Clone) {
        for entry in &mut self.entries {
            if !executors.clone().any(|executor| {
                executor.executor == entry.address && executor.started_nanoseconds == entry.started
            }) {
                entry.identifier = NO_EXECUTOR;
            }
        }
        for executor in executors {
            let address = executor.executor;
            if self.identifier(address) == NO_EXECUTOR
                && let Some(entry) = self
                    .entries
                    .iter_mut()
                    .find(|entry| entry.identifier == NO_EXECUTOR)
            {
                *entry = ExecutorIdentity {
                    address,
                    started: executor.started_nanoseconds,
                    identifier: self.next,
                };
                self.next += 1;
            }
        }
    }

    fn identifier(&self, executor: usize) -> u64 {
        self.entries
            .iter()
            .find_map(|entry| {
                (executor == entry.address && entry.identifier != NO_EXECUTOR)
                    .then_some(entry.identifier)
            })
            .unwrap_or(NO_EXECUTOR)
    }
}

/// The state that stays between samples. Every board keeps it in static RAM,
/// so the sample buffers are not part of it.
struct Sampler {
    next_attempt: Instant,
    identifiers: ExecutorIdentifiers,
}

impl Default for Sampler {
    fn default() -> Self {
        Self {
            next_attempt: Instant::MIN,
            identifiers: Default::default(),
        }
    }
}

/// Returns the board-wide sampler state shared by all guests.
fn sampler() -> &'static Mutex<CriticalSectionRawMutex, Sampler> {
    static SAMPLER: OnceLock<Mutex<CriticalSectionRawMutex, Sampler>> = OnceLock::new();
    SAMPLER.get_or_init(|| Mutex::new(Sampler::default()))
}

/// A sample buffer of `length` empty records, or `None` if the heap cannot hold
/// it. It lives for one call.
fn buffer<T: Default>(length: usize) -> Option<Vec<T>> {
    let mut buffer = Vec::new();
    buffer.try_reserve_exact(length).ok()?;
    buffer.resize_with(length, T::default);
    Some(buffer)
}

/// The checked output ranges of one call.
#[derive(Clone, Copy)]
pub struct Request {
    header: GuestSlice<u8>,
    executors: GuestSlice<u8>,
    tasks: GuestSlice<u8>,
}

impl Request {
    /// Starts a call with the parameters of the import: the record version that
    /// the guest reads, then the header and the two buffers. `Err` is the status
    /// of a call that ends at once: the guest does not stop for it.
    pub(crate) fn start(
        state: &TaskMetricsState,
        memory: &GuestMemory<'_>,
        record_version: u32,
        [header, executors, executor_capacity, tasks, task_capacity]: [WasmUsize; 5],
    ) -> Result<Self, i32> {
        if u64::from(record_version) != RECORD_VERSION {
            return Err(STATUS_UNSUPPORTED_VERSION);
        }
        let request = Self::prepare(
            memory,
            header,
            executors,
            executor_capacity,
            tasks,
            task_capacity,
        )
        .ok_or(STATUS_INVALID_MEMORY)?;
        let Ok(sampler) = sampler().try_lock() else {
            return Err(STATUS_BUSY);
        };
        request.check_rate_limit(&sampler, state, Instant::now())
    }

    /// Rejects calls within either the per-guest interval or the board-wide interval.
    fn check_rate_limit(
        self,
        sampler: &Sampler,
        state: &TaskMetricsState,
        now: Instant,
    ) -> Result<Self, i32> {
        if now < state.next_sample || now < sampler.next_attempt {
            return Err(STATUS_BUSY);
        }
        Ok(self)
    }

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
        state: &mut TaskMetricsState,
        manager: &Manager,
        memory: &mut GuestMemory<'_>,
    ) -> i32 {
        if !self.valid_in(memory) {
            return STATUS_INVALID_MEMORY;
        }
        // The mutex does not hold a critical section during sampling.
        let Ok(mut sampler) = sampler().try_lock() else {
            return STATUS_BUSY;
        };
        self.sample(
            &mut sampler,
            state,
            Instant::now(),
            memory,
            |executors, tasks| manager.sample_metrics(executors, tasks),
        )
    }

    fn sample(
        &self,
        sampler: &mut Sampler,
        state: &mut TaskMetricsState,
        now: Instant,
        memory: &mut GuestMemory<'_>,
        read: impl FnOnce(
            &mut [ExecutorMetricsSlot],
            &mut [TaskMetrics],
        ) -> Result<MetricsSample, MetricsError>,
    ) -> i32 {
        if now < state.next_sample || now < sampler.next_attempt {
            return STATUS_BUSY;
        }
        let task_capacity = if state.allow_per_task {
            // The full byte range was validated against guest memory.
            (self.tasks.len() as usize / size_of::<TaskRecord>()).min(TASK_RECORD_LIMIT)
        } else {
            0
        };
        sampler.next_attempt = now.saturating_add(BOARD_INTERVAL);
        // Without the grant, the task buffer is empty and takes no heap.
        let (Some(mut slots), Some(mut records)) =
            (buffer(EXECUTOR_RECORD_LIMIT), buffer(task_capacity))
        else {
            return STATUS_BUSY;
        };
        let mut sample = match read(&mut slots, &mut records) {
            Ok(sample) => sample,
            Err(MetricsError::Busy) => return STATUS_BUSY,
            Err(MetricsError::Unavailable) => return STATUS_UNAVAILABLE,
        };
        if !state.allow_per_task {
            sample.task_count = 0;
        }
        let executors = slots[..sample.executor_count.min(slots.len())]
            .iter()
            .filter_map(ExecutorMetricsSlot::metrics);
        sampler.identifiers.update(executors.clone());
        let tasks = &records[..sample.task_count.min(task_capacity)];
        self.write(memory, &sampler.identifiers, sample, executors, tasks);
        state.next_sample = now.saturating_add(state.interval);
        STATUS_SUCCESS
    }

    fn write<'a>(
        &self,
        memory: &mut GuestMemory<'_>,
        identifiers: &ExecutorIdentifiers,
        sample: MetricsSample,
        executors: impl Iterator<Item = &'a ExecutorMetrics>,
        tasks: &[TaskMetrics],
    ) {
        let header = memory.bytes_mut(self.header).unwrap();
        let count = |count: usize| u32::try_from(count).unwrap_or(u32::MAX).to_le_bytes();
        header[0..8].copy_from_slice(&sample.timestamp_nanoseconds.to_le_bytes());
        header[8..12].copy_from_slice(&count(sample.executor_count));
        header[12..16].copy_from_slice(&count(sample.task_count));
        header[16..24].copy_from_slice(&RECORD_VERSION.to_le_bytes());

        // A buffer of zero records has no bytes, and may have a null offset.
        if !self.executors.is_empty() {
            let (records, _) = memory
                .bytes_mut(self.executors)
                .unwrap()
                .as_chunks_mut::<{ size_of::<ExecutorRecord>() }>();
            for (record, executor) in records.iter_mut().zip(executors) {
                let idle = executor.idle_nanoseconds.unwrap_or(IDLE_UNMEASURED);
                let identifier = identifiers.identifier(executor.executor);
                record[0..8].copy_from_slice(&identifier.to_le_bytes());
                record[8..16].copy_from_slice(&executor.busy_nanoseconds.to_le_bytes());
                record[16..24].copy_from_slice(&idle.to_le_bytes());
                record[24..32].copy_from_slice(&executor.timestamp_nanoseconds.to_le_bytes());
            }
        }
        if !tasks.is_empty() {
            let (records, _) = memory
                .bytes_mut(self.tasks)
                .unwrap()
                .as_chunks_mut::<{ size_of::<TaskRecord>() }>();
            for (record, task) in records.iter_mut().zip(tasks) {
                let executor = task
                    .executor
                    .map_or(NO_EXECUTOR, |executor| identifiers.identifier(executor));
                // 16 bits wide on 32-bit hosts and 32 bits wide on 64-bit hosts.
                let identifier = usize::from(task.identifier) as u32;
                record[0..8].copy_from_slice(&task.busy_nanoseconds.to_le_bytes());
                record[8..12].copy_from_slice(&identifier.to_le_bytes());
                record[12..16].fill(0);
                record[16..24].copy_from_slice(&task.generation.to_le_bytes());
                record[24..32].copy_from_slice(&executor.to_le_bytes());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xila::task::TaskIdentifier;

    const HEADER: WasmUsize = 8;
    const EXECUTORS: WasmUsize = 32;
    const TASKS: WasmUsize = 96;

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
            runtime_memory: None,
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
        let mut bytes = [0xaa; 192];
        let mut memory = GuestMemory::new(&mut bytes);
        let request = Request::prepare(&memory, HEADER, EXECUTORS, 2, TASKS, 3).unwrap();
        let mut identifiers = ExecutorIdentifiers::default();
        let first = executor(0xdead_0000, Some(4));
        let second = executor(0xbeef_0000, None);
        identifiers.update([&first, &second].into_iter());
        let executors = [second, first];
        let tasks = [task(1, Some(0xbeef_0000)), task(2, None)];
        identifiers.update(executors.iter());
        request.write(&mut memory, &identifiers, SAMPLE, executors.iter(), &tasks);
        assert_eq!(word(&bytes, 8), 99);
        assert_eq!((half(&bytes, 16), half(&bytes, 20)), (2, 2));
        assert_eq!(word(&bytes, 24), RECORD_VERSION);
        let record = |offset: usize| [0, 8, 16, 24].map(|field| word(&bytes, offset + field));
        assert_eq!(record(32), [1, 10, IDLE_UNMEASURED, 20]);
        assert_eq!(record(64), [0, 10, 4, 20]);
        assert_eq!(word(&bytes, 96), 30);
        assert_eq!((half(&bytes, 104), half(&bytes, 108)), (1, 0));
        assert_eq!(word(&bytes, 112), (1 << 32) + 5);
        assert_eq!(word(&bytes, 120), 1);
        assert_eq!(word(&bytes, 152), NO_EXECUTOR);
        assert_eq!(bytes[160..], [0xaa; 32]);
    }

    #[test]
    fn executor_restart_at_the_same_address_gets_a_new_identifier() {
        let mut identifiers = ExecutorIdentifiers::default();
        let mut executor = executor(1, None);
        identifiers.update([&executor].into_iter());
        assert_eq!(identifiers.identifier(1), 0);
        executor.started_nanoseconds += 1;
        identifiers.update([&executor].into_iter());
        assert_eq!(identifiers.identifier(1), 1);
        identifiers.update(core::iter::empty());
        identifiers.update([&executor].into_iter());
        assert_eq!(identifiers.identifier(1), 2);
    }

    #[test]
    fn short_buffers_receive_the_first_records_and_the_full_counts() {
        let mut bytes = [0xaa; 192];
        let mut memory = GuestMemory::new(&mut bytes);
        let request = Request::prepare(&memory, HEADER, EXECUTORS, 1, TASKS, 1).unwrap();
        let mut sampler = Sampler::default();
        let mut state = TaskMetricsState::new(LaunchOptions {
            allow_per_task_metrics: true,
            ..Default::default()
        });
        let status = request.sample(
            &mut sampler,
            &mut state,
            Instant::MIN,
            &mut memory,
            |_, tasks| {
                assert_eq!(tasks.len(), 1);
                tasks[0] = task(1, None);
                Ok(SAMPLE)
            },
        );
        assert_eq!(status, STATUS_SUCCESS);
        assert_eq!((half(&bytes, 16), half(&bytes, 20)), (2, 2));
        assert_eq!(word(&bytes, 96), 30);
        assert_eq!(bytes[128..], [0xaa; 64]);
    }

    #[test]
    fn start_rejects_guest_and_board_limits_before_suspension() {
        let mut bytes = [0xaa; 192];
        let memory = GuestMemory::new(&mut bytes);
        let request = Request::prepare(&memory, HEADER, EXECUTORS, 1, TASKS, 1).unwrap();
        let mut sampler = Sampler::default();
        let mut state = TaskMetricsState::default();
        let now = Instant::from_millis(100);
        assert!(request.check_rate_limit(&sampler, &state, now).is_ok());

        sampler.next_attempt = now + BOARD_INTERVAL;
        assert_eq!(
            request.check_rate_limit(&sampler, &state, now).err(),
            Some(STATUS_BUSY)
        );
        assert!(
            request
                .check_rate_limit(&sampler, &state, now + BOARD_INTERVAL)
                .is_ok()
        );

        sampler.next_attempt = Instant::MIN;
        state.next_sample = now + Duration::from_millis(10);
        assert_eq!(
            request.check_rate_limit(&sampler, &state, now).err(),
            Some(STATUS_BUSY)
        );
    }

    #[test]
    fn guest_and_board_limits_leave_all_outputs_unchanged() {
        let mut bytes = [0xaa; 192];
        let mut memory = GuestMemory::new(&mut bytes);
        let request = Request::prepare(&memory, HEADER, EXECUTORS, 1, TASKS, 1).unwrap();
        let mut sampler = Sampler::default();
        let mut first = TaskMetricsState::default();
        let mut second = TaskMetricsState::default();
        let read = |_: &mut [ExecutorMetricsSlot], tasks: &mut [TaskMetrics]| {
            assert!(tasks.is_empty());
            Ok(SAMPLE)
        };
        assert_eq!(
            request.sample(&mut sampler, &mut first, Instant::MIN, &mut memory, read),
            STATUS_SUCCESS
        );
        memory.as_mut_slice().fill(0xaa);
        for (now, guest) in [
            (Instant::MIN + BOARD_INTERVAL, &mut first),
            (
                Instant::MIN + (BOARD_INTERVAL - Duration::from_millis(1)),
                &mut second,
            ),
        ] {
            assert_eq!(
                request.sample(&mut sampler, guest, now, &mut memory, |_, _| unreachable!()),
                STATUS_BUSY
            );
            assert_eq!(memory.as_mut_slice(), &[0xaa; 192]);
        }
        assert_eq!(
            request.sample(
                &mut sampler,
                &mut second,
                Instant::MIN + BOARD_INTERVAL,
                &mut memory,
                |_, _| { Err(MetricsError::Busy) }
            ),
            STATUS_BUSY
        );
        assert_eq!(memory.as_mut_slice(), &[0xaa; 192]);
        assert_eq!(
            request.sample(
                &mut sampler,
                &mut second,
                Instant::MIN + BOARD_INTERVAL,
                &mut memory,
                |_, _| { unreachable!() }
            ),
            STATUS_BUSY
        );
        assert_eq!(memory.as_mut_slice(), &[0xaa; 192]);
        assert_eq!(
            request.sample(
                &mut sampler,
                &mut first,
                Instant::from_millis(u64::from(DEFAULT_TASK_METRICS_INTERVAL_MILLISECONDS)),
                &mut memory,
                read
            ),
            STATUS_SUCCESS
        );
    }

    #[test]
    fn overlapping_outputs_leave_all_buffers_unchanged() {
        let mut bytes = [0xaa; 192];
        let memory = GuestMemory::new(&mut bytes);
        for (executors, tasks) in [(16, TASKS), (EXECUTORS, 12), (EXECUTORS, 48)] {
            assert!(Request::prepare(&memory, HEADER, executors, 1, tasks, 1).is_none());
        }
        assert!(Request::prepare(&memory, HEADER, HEADER, 0, EXECUTORS, 1).is_some());
        assert_eq!(bytes, [0xaa; 192]);
    }

    #[test]
    fn rejects_ranges_outside_guest_memory() {
        let mut bytes = [0xaa; 192];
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
        assert!(prepare(0, 0, 0, 0, 0));
        assert!(!prepare(170, 0, 0, 0, 0));
        assert!(!prepare(HEADER, EXECUTORS, 6, 0, 0));
        assert!(!prepare(HEADER, 0, 1, 0, 0));
        assert!(!prepare(HEADER, 0, 0, TASKS, 4));
        assert!(!prepare(HEADER, EXECUTORS, WasmUsize::MAX, 0, 0));
        assert_eq!(bytes, [0xaa; 192]);
    }
}
