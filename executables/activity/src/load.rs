use crate::task_list::{self, TaskList};
use xila::task::{
    Manager,
    metrics::{ENABLED, ExecutorMetrics, ExecutorMetricsSlot, MetricsError, TaskMetrics},
};
use xila_task_metrics::{
    EXECUTOR_RECORD_LIMIT, ExecutorRecord, IDLE_UNMEASURED, NO_EXECUTOR, TaskRecord, executor_load,
    total_load,
};

/// Shortest window that gives new loads. A control action forces a refresh,
/// which can follow the previous one at once; such a window shows only the
/// handling of that action.
const MINIMUM_WINDOW_NANOSECONDS: u64 = 50_000_000;
const CAPACITY: usize = if ENABLED || cfg!(test) {
    EXECUTOR_RECORD_LIMIT
} else {
    0
};

/// The processor load to show, in thousandths.
#[derive(Debug, PartialEq, Eq)]
pub enum Load<'a> {
    /// This system does not collect task metrics.
    Unavailable,
    Available {
        total: Option<u16>,
        executors: &'a [ExecutorLoad],
        /// False when a control refresh reuses the previous sample.
        fresh: bool,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecutorLoad {
    pub executor: usize,
    /// An executor needs two samples before it has a load.
    pub load: Option<u16>,
}

/// Computes loads from successive samples of executor and task counters. It
/// keeps the executor counters and the task counters of one sample.
#[derive(Default)]
pub struct Sampler {
    previous: [ExecutorRecord; CAPACITY],
    count: usize,
    timestamp: u64,
    loads: [ExecutorLoad; CAPACITY],
    tasks: TaskList,
    /// The state that [`Sampler::latest`] reports.
    fresh: bool,
    unavailable: bool,
}

impl Sampler {
    /// Reads one sample. Read the result with [`Sampler::latest`] and
    /// [`Sampler::tasks`].
    pub fn sample(&mut self, manager: &Manager) {
        if !ENABLED {
            self.unavailable = true;
            return;
        }
        let mut executors = [ExecutorMetricsSlot::default(); CAPACITY];
        // One call reads both sets, so that they share one window.
        let mut tasks = [TaskMetrics::default(); task_list::CAPACITY];
        let result = manager.sample_metrics(&mut executors, &mut tasks);
        let count = result.map_or(0, |sample| sample.executor_count);
        let task_count = result.map_or(0, |sample| sample.task_count);
        let mut records = [TaskRecord::default(); task_list::CAPACITY];
        let records = &mut records[..task_count.min(tasks.len())];
        for (record, task) in records.iter_mut().zip(&tasks) {
            *record = task_record(task);
        }
        let _ = self.update(
            result.map(|sample| sample.timestamp_nanoseconds),
            executors[..count.min(executors.len())]
                .iter()
                .filter_map(ExecutorMetricsSlot::metrics)
                .map(record),
            records,
        );
    }

    /// The loads of the last sample.
    pub fn latest(&self) -> Load<'_> {
        if self.unavailable {
            Load::Unavailable
        } else {
            self.load(self.fresh)
        }
    }

    /// The busiest tasks of the last sample.
    pub fn tasks(&self) -> &TaskList {
        &self.tasks
    }

    /// The busiest tasks of the last sample, to name them.
    pub fn tasks_mut(&mut self) -> &mut TaskList {
        &mut self.tasks
    }

    fn update(
        &mut self,
        timestamp: Result<u64, MetricsError>,
        executors: impl Iterator<Item = ExecutorRecord> + Clone,
        tasks: &[TaskRecord],
    ) -> Load<'_> {
        self.unavailable = false;
        let timestamp = match timestamp {
            Ok(timestamp) => timestamp,
            Err(MetricsError::Busy) => {
                self.fresh = false;
                return self.load(false);
            }
            Err(MetricsError::Unavailable) => {
                self.count = 0;
                self.tasks.reset();
                self.unavailable = true;
                return Load::Unavailable;
            }
        };
        let window = timestamp.saturating_sub(self.timestamp);
        let fresh = self.count == 0 || window >= MINIMUM_WINDOW_NANOSECONDS;
        if fresh {
            for (slot, current) in self.loads.iter_mut().zip(executors.clone()) {
                *slot = ExecutorLoad {
                    executor: current.executor as usize,
                    load: self.previous[..self.count]
                        .iter()
                        .find(|previous| previous.executor == current.executor)
                        .and_then(|previous| executor_load(previous, &current)),
                };
            }
            self.count = 0;
            for (previous, current) in self.previous.iter_mut().zip(executors) {
                *previous = current;
                self.count += 1;
            }
            self.timestamp = timestamp;
            self.tasks.update(timestamp, tasks);
        }
        self.fresh = fresh;
        self.load(fresh)
    }

    fn load(&self, fresh: bool) -> Load<'_> {
        let executors = &self.loads[..self.count];
        Load::Available {
            total: total_load(executors.iter().map(|executor| executor.load)),
            executors,
            fresh,
        }
    }
}

fn record(executor: &ExecutorMetrics) -> ExecutorRecord {
    ExecutorRecord {
        executor: executor.executor as u64,
        busy_nanoseconds: executor.busy_nanoseconds,
        idle_nanoseconds: executor.idle_nanoseconds.unwrap_or(IDLE_UNMEASURED),
        timestamp_nanoseconds: executor.timestamp_nanoseconds,
    }
}

/// The inner identifier has 16 bits on a 32-bit target and 32 bits on a 64-bit target.
#[allow(clippy::unnecessary_cast)]
fn task_record(task: &TaskMetrics) -> TaskRecord {
    TaskRecord {
        busy_nanoseconds: task.busy_nanoseconds,
        identifier: task.identifier.into_inner() as u32,
        reserved: 0,
        generation: task.generation,
        executor: task
            .executor
            .map_or(NO_EXECUTOR, |executor| executor as u64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SECOND: u64 = 1_000_000_000;

    fn snapshot<'a>(
        sampler: &'a mut Sampler,
        seconds: u64,
        executors: &[(usize, u64, Option<u64>)],
    ) -> Load<'a> {
        let timestamp = seconds * SECOND;
        sampler.update(
            Ok(timestamp),
            executors
                .iter()
                .map(|&(executor, busy, idle)| ExecutorRecord {
                    executor: executor as u64,
                    busy_nanoseconds: busy,
                    idle_nanoseconds: idle.unwrap_or(IDLE_UNMEASURED),
                    timestamp_nanoseconds: timestamp,
                }),
            &[],
        )
    }

    fn load(executor: usize, load: Option<u16>) -> ExecutorLoad {
        ExecutorLoad { executor, load }
    }

    #[test]
    fn missing_metrics_are_unavailable_and_drop_the_baseline() {
        let mut sampler = Sampler::default();
        assert_eq!(
            sampler.update(Err(MetricsError::Unavailable), core::iter::empty(), &[]),
            Load::Unavailable
        );
        assert_eq!(
            snapshot(&mut sampler, 1, &[(1, 0, None)]),
            Load::Available {
                total: None,
                executors: &[load(1, None)],
                fresh: true
            }
        );
        assert_eq!(
            sampler.update(Err(MetricsError::Unavailable), core::iter::empty(), &[]),
            Load::Unavailable
        );
        assert_eq!(
            snapshot(&mut sampler, 1, &[(1, 0, None)]),
            Load::Available {
                total: None,
                executors: &[load(1, None)],
                fresh: true
            }
        );
    }

    #[test]
    fn loads_use_idle_time_when_measured() {
        let mut sampler = Sampler::default();
        snapshot(&mut sampler, 1, &[(1, 0, Some(0)), (2, 0, None)]);
        assert_eq!(
            snapshot(
                &mut sampler,
                2,
                &[(1, SECOND / 10, Some(SECOND / 2)), (2, SECOND / 10, None)],
            ),
            Load::Available {
                total: Some(300),
                executors: &[load(1, Some(500)), load(2, Some(100))],
                fresh: true,
            }
        );
    }

    #[test]
    fn disappeared_and_new_executors_do_not_count() {
        let mut sampler = Sampler::default();
        snapshot(&mut sampler, 1, &[(1, 0, None), (2, 0, None)]);
        assert_eq!(
            snapshot(&mut sampler, 2, &[(2, SECOND / 4, None), (3, SECOND, None)]),
            Load::Available {
                total: Some(250),
                executors: &[load(2, Some(250)), load(3, None)],
                fresh: true,
            }
        );
    }

    #[test]
    fn busy_and_early_refreshes_keep_the_last_loads_and_baseline() {
        let mut sampler = Sampler::default();
        snapshot(&mut sampler, 1, &[(1, 0, None)]);
        let expected = Load::Available {
            total: Some(500),
            executors: &[load(1, Some(500))],
            fresh: true,
        };
        assert_eq!(
            snapshot(&mut sampler, 2, &[(1, SECOND / 2, None)]),
            expected
        );
        let early = 2 * SECOND + 1000;
        let record = ExecutorRecord {
            executor: 1,
            busy_nanoseconds: SECOND / 2 + 1000,
            idle_nanoseconds: IDLE_UNMEASURED,
            timestamp_nanoseconds: early,
        };
        assert_eq!(
            sampler.update(Ok(early), core::iter::once(record), &[]),
            Load::Available {
                total: Some(500),
                executors: &[load(1, Some(500))],
                fresh: false,
            }
        );
        assert_eq!(
            sampler.update(Err(MetricsError::Busy), core::iter::once(record), &[]),
            Load::Available {
                total: Some(500),
                executors: &[load(1, Some(500))],
                fresh: false,
            }
        );
        assert_eq!(snapshot(&mut sampler, 3, &[(1, SECOND, None)]), expected);
    }

    #[test]
    fn tasks_follow_the_window_of_the_executors() {
        let task = |identifier, busy| TaskRecord {
            busy_nanoseconds: busy,
            identifier,
            reserved: 0,
            generation: 1,
            executor: 1,
        };
        let executor = |timestamp| ExecutorRecord {
            executor: 1,
            busy_nanoseconds: 0,
            idle_nanoseconds: IDLE_UNMEASURED,
            timestamp_nanoseconds: timestamp,
        };
        let mut sampler = Sampler::default();
        let _ = sampler.update(
            Ok(SECOND),
            core::iter::once(executor(SECOND)),
            &[task(1, 0), task(2, 0)],
        );
        assert!(!sampler.tasks().ready());
        let _ = sampler.update(
            Ok(2 * SECOND),
            core::iter::once(executor(2 * SECOND)),
            &[task(1, SECOND / 5), task(2, SECOND / 2)],
        );
        assert!(sampler.tasks().ready());
        assert_eq!(
            sampler
                .tasks()
                .rows()
                .iter()
                .map(|row| row.share)
                .collect::<alloc::vec::Vec<_>>(),
            [500, 200]
        );
        // A refresh without a new window keeps the rows.
        let _ = sampler.update(
            Ok(2 * SECOND + 1000),
            core::iter::once(executor(2 * SECOND + 1000)),
            &[task(1, SECOND), task(2, SECOND)],
        );
        assert_eq!(sampler.tasks().rows().len(), 2);
        assert!(!sampler.fresh);
        let _ = sampler.update(Err(MetricsError::Unavailable), core::iter::empty(), &[]);
        assert_eq!(sampler.latest(), Load::Unavailable);
        assert!(!sampler.tasks().ready());
        assert!(sampler.tasks().rows().is_empty());
    }
}
