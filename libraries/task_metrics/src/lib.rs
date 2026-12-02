//! Fixed-size task and executor activity records, and the loads computed from
//! two samples of them.
//!
//! The WebAssembly host call `xila_task_metrics` writes these records into
//! guest memory. Native applications fill them from Core's
//! `task::Manager::get_metrics`. Core's `task::metrics` module defines the
//! meaning of each counter.
//!
//! A load is a share of a sample window, in thousandths: `0` to [`FULL_LOAD`].
//! No function of this crate allocates.

#![no_std]

/// The load of an executor or a task that is busy for the whole window.
pub const FULL_LOAD: u16 = 1000;

/// [`ExecutorRecord::idle_nanoseconds`] of an executor whose platform does not
/// measure idle time.
pub const IDLE_UNMEASURED: u64 = u64::MAX;

/// [`TaskRecord::executor`] of a task that no executor counts.
pub const NO_EXECUTOR: u64 = u64::MAX;

/// Host call status: the host wrote the records.
pub const STATUS_SUCCESS: i32 = 0;
/// Host call status: an output range is not inside guest memory.
pub const STATUS_INVALID_MEMORY: i32 = 2;
/// Host call status: this system does not collect task metrics.
pub const STATUS_UNAVAILABLE: i32 = 3;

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

/// Load of an executor between two of its records.
///
/// The load is `1 - Δidle / Δtimestamp` when both records measure idle time,
/// else `Δbusy / Δtimestamp`, clamped to `0..=FULL_LOAD`. Returns `None` when
/// the window is empty or a counter went backwards (a reset): such a pair says
/// nothing about the window.
pub fn executor_load(previous: &ExecutorRecord, current: &ExecutorRecord) -> Option<u16> {
    let window = current
        .timestamp_nanoseconds
        .checked_sub(previous.timestamp_nanoseconds)
        .filter(|window| *window != 0)?;
    let busy = current
        .busy_nanoseconds
        .checked_sub(previous.busy_nanoseconds)?;
    let measured =
        previous.idle_nanoseconds != IDLE_UNMEASURED && current.idle_nanoseconds != IDLE_UNMEASURED;
    let busy = if measured {
        let idle = current
            .idle_nanoseconds
            .checked_sub(previous.idle_nanoseconds)?;
        window.saturating_sub(idle)
    } else {
        busy
    };
    Some(thousandths(busy, window))
}

/// The load of each executor of `current`, in the same order.
///
/// An executor that `previous` does not contain has no load yet. An executor
/// that is only in `previous` disappeared and is not reported.
pub fn executor_loads<'a>(
    previous: &'a [ExecutorRecord],
    current: &'a [ExecutorRecord],
) -> impl Iterator<Item = Option<u16>> + 'a {
    current.iter().map(|current| {
        previous
            .iter()
            .find(|previous| previous.executor == current.executor)
            .and_then(|previous| executor_load(previous, current))
    })
}

/// The load of the system: the mean of the known executor loads.
pub fn total_load(loads: impl IntoIterator<Item = Option<u16>>) -> Option<u16> {
    let (sum, count) = loads
        .into_iter()
        .flatten()
        .fold((0u64, 0u64), |(sum, count), load| {
            (sum + u64::from(load), count + 1)
        });
    // Rounded to nearest.
    (count != 0).then(|| ((sum + count / 2) / count) as u16)
}

/// Writes the share of each task of `current` into `shares`, in the same order.
///
/// `window_nanoseconds` is the difference of the two
/// [`SnapshotHeader::timestamp_nanoseconds`]. A share is `Δbusy / window`. The
/// host adds task busy time when a poll ends, so the shares of one executor can
/// sum above the window: the function then divides each of them by that sum. A
/// task that `previous` does not contain with the same identifier and
/// generation, or that has no executor, has a share of zero. Entries of
/// `shares` after the last task are unchanged, and tasks after the last entry
/// are ignored.
pub fn task_shares(
    previous: &[TaskRecord],
    current: &[TaskRecord],
    window_nanoseconds: u64,
    shares: &mut [u16],
) {
    let busy = |task: &TaskRecord| {
        if task.executor == NO_EXECUTOR {
            return 0;
        }
        previous
            .iter()
            .find(|previous| {
                previous.identifier == task.identifier && previous.generation == task.generation
            })
            .map_or(0, |previous| {
                task.busy_nanoseconds
                    .saturating_sub(previous.busy_nanoseconds)
            })
    };
    let count = current.len().min(shares.len());
    for first in 0..count {
        let executor = current[first].executor;
        // Each executor is handled once, at its first task.
        if current[..first]
            .iter()
            .any(|task| task.executor == executor)
        {
            continue;
        }
        let total = current
            .iter()
            .filter(|task| task.executor == executor)
            .fold(0u64, |total, task| total.saturating_add(busy(task)));
        let divisor = total.max(window_nanoseconds);
        for (task, share) in current[first..count].iter().zip(&mut shares[first..count]) {
            if task.executor == executor {
                *share = if window_nanoseconds == 0 {
                    0
                } else {
                    thousandths(busy(task), divisor)
                };
            }
        }
    }
}

/// `part / whole` in thousandths, rounded to nearest and at most [`FULL_LOAD`].
/// `whole` must not be zero.
fn thousandths(part: u64, whole: u64) -> u16 {
    let value =
        (u128::from(part) * u128::from(FULL_LOAD) + u128::from(whole / 2)) / u128::from(whole);
    value.min(u128::from(FULL_LOAD)) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    fn executor(identifier: u64, busy: u64, idle: u64, timestamp: u64) -> ExecutorRecord {
        ExecutorRecord {
            executor: identifier,
            busy_nanoseconds: busy,
            idle_nanoseconds: idle,
            timestamp_nanoseconds: timestamp,
        }
    }

    fn task(identifier: u32, generation: u32, executor: u64, busy: u64) -> TaskRecord {
        TaskRecord {
            busy_nanoseconds: busy,
            identifier,
            generation,
            executor,
        }
    }

    #[test]
    fn measured_idle_time_takes_precedence_over_busy_time() {
        let previous = executor(1, 100, 500, 1000);
        // Busy time says 10 %, idle time says 25 %: executor bookkeeping and
        // other work on the core count as load.
        let current = executor(1, 200, 1250, 2000);
        assert_eq!(executor_load(&previous, &current), Some(250));
    }

    #[test]
    fn missing_idle_time_falls_back_to_busy_time() {
        let previous = executor(1, 100, IDLE_UNMEASURED, 1000);
        let current = executor(1, 400, IDLE_UNMEASURED, 2000);
        assert_eq!(executor_load(&previous, &current), Some(300));
        // The idle hook appeared during the window.
        let current = executor(1, 400, 900, 2000);
        assert_eq!(executor_load(&previous, &current), Some(300));
    }

    #[test]
    fn counter_reset_and_empty_window_give_no_load() {
        let previous = executor(1, 500, 500, 1000);
        for current in [
            executor(1, 10, 600, 2000),
            executor(1, 600, 10, 2000),
            executor(1, 600, 600, 10),
            executor(1, 600, 600, 1000),
        ] {
            assert_eq!(executor_load(&previous, &current), None, "{current:?}");
        }
    }

    #[test]
    fn loads_are_clamped() {
        // Rounding can make idle time exceed the window.
        assert_eq!(
            executor_load(&executor(1, 0, 0, 0), &executor(1, 0, 101, 100)),
            Some(0)
        );
        assert_eq!(
            executor_load(
                &executor(1, 0, IDLE_UNMEASURED, 0),
                &executor(1, 150, IDLE_UNMEASURED, 100)
            ),
            Some(FULL_LOAD)
        );
        assert_eq!(
            executor_load(
                &executor(1, 0, IDLE_UNMEASURED, 0),
                &executor(1, u64::MAX, IDLE_UNMEASURED, 1)
            ),
            Some(FULL_LOAD)
        );
    }

    #[test]
    fn executors_are_matched_by_identifier() {
        let previous = [executor(1, 0, 0, 0), executor(2, 0, 0, 0)];
        // Executor 1 disappeared, executor 3 appeared.
        let current = [executor(3, 0, 0, 1000), executor(2, 0, 400, 1000)];
        let mut loads = executor_loads(&previous, &current);
        assert_eq!(loads.next(), Some(None));
        assert_eq!(loads.next(), Some(Some(600)));
        assert_eq!(loads.next(), None);
        assert_eq!(total_load(executor_loads(&previous, &current)), Some(600));
    }

    #[test]
    fn total_load_is_the_mean_of_known_loads() {
        assert_eq!(total_load([Some(1000), None, Some(1)]), Some(501));
        assert_eq!(total_load([None, None]), None);
        assert_eq!(total_load([]), None);
    }

    #[test]
    fn task_shares_divide_busy_time_by_the_window() {
        let previous = [task(1, 0, 7, 100), task(2, 0, 7, 0)];
        let current = [task(1, 0, 7, 350), task(2, 0, 7, 500)];
        let mut shares = [9; 3];
        task_shares(&previous, &current, 1000, &mut shares);
        assert_eq!(shares, [250, 500, 9]);
    }

    #[test]
    fn task_shares_are_normalised_per_executor() {
        let previous = [task(1, 0, 7, 0), task(2, 0, 8, 0), task(3, 0, 7, 0)];
        // A long poll that ends in this window: executor 7 sums to 400 %.
        let current = [task(1, 0, 7, 3000), task(2, 0, 8, 500), task(3, 0, 7, 1000)];
        let mut shares = [0; 3];
        task_shares(&previous, &current, 1000, &mut shares);
        assert_eq!(shares, [750, 500, 250]);
        // A short buffer still divides by the sum of every task.
        let mut shares = [0; 1];
        task_shares(&previous, &current, 1000, &mut shares);
        assert_eq!(shares, [750]);
    }

    #[test]
    fn new_reused_reset_and_adopted_tasks_have_no_share() {
        let previous = [task(1, 0, 7, 100), task(3, 0, 7, 500)];
        let current = [
            // A new task with the identifier of an old one.
            task(1, 1, 7, 900),
            // A new task.
            task(2, 0, 7, 900),
            // A counter that went backwards.
            task(3, 0, 7, 100),
            task(4, 0, NO_EXECUTOR, 900),
        ];
        let mut shares = [9; 4];
        task_shares(&previous, &current, 1000, &mut shares);
        assert_eq!(shares, [0; 4]);
        let mut shares = [9; 1];
        task_shares(&[task(1, 0, 7, 0)], &[task(1, 0, 7, 100)], 0, &mut shares);
        assert_eq!(shares, [0]);
    }
}
