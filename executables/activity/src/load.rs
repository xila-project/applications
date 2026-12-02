use alloc::vec::Vec;
use xila::task::metrics::{ExecutorMetrics, MetricsSnapshot};
use xila_task_metrics::{ExecutorRecord, IDLE_UNMEASURED, executor_loads, total_load};

/// Shortest window that gives new loads. A control action forces a refresh,
/// which can follow the previous one at once; such a window shows only the
/// handling of that action.
const MINIMUM_WINDOW_NANOSECONDS: u64 = 50_000_000;

/// The processor load to show, in thousandths.
#[derive(Debug, PartialEq, Eq)]
pub enum Load<'a> {
    /// This system does not collect task metrics.
    Unavailable,
    /// Loads need a second sample.
    Measuring,
    Measured {
        total: u16,
        /// One entry for each executor of the last sample; `None` for an
        /// executor that appeared during the window.
        executors: &'a [Option<u16>],
    },
}

/// Computes loads from successive metrics samples. It keeps only the executor
/// counters of one sample, not the task list.
#[derive(Default)]
pub struct Sampler {
    previous: Vec<ExecutorRecord>,
    timestamp: u64,
    loads: Vec<Option<u16>>,
}

impl Sampler {
    pub fn sample(&mut self, snapshot: Option<&MetricsSnapshot>) -> Load<'_> {
        let Some(snapshot) = snapshot else {
            *self = Self::default();
            return Load::Unavailable;
        };
        let window = snapshot
            .timestamp_nanoseconds
            .saturating_sub(self.timestamp);
        if self.previous.is_empty() || window >= MINIMUM_WINDOW_NANOSECONDS {
            let current: Vec<_> = snapshot.executors.iter().map(record).collect();
            self.loads.clear();
            self.loads.extend(executor_loads(&self.previous, &current));
            self.previous = current;
            self.timestamp = snapshot.timestamp_nanoseconds;
        }
        match total_load(self.loads.iter().copied()) {
            Some(total) => Load::Measured {
                total,
                executors: &self.loads,
            },
            None => Load::Measuring,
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

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const SECOND: u64 = 1_000_000_000;

    fn snapshot(seconds: u64, executors: &[(usize, u64, Option<u64>)]) -> MetricsSnapshot {
        MetricsSnapshot {
            timestamp_nanoseconds: seconds * SECOND,
            tasks: vec![],
            executors: executors
                .iter()
                .map(|&(executor, busy, idle)| ExecutorMetrics {
                    spawner: 0,
                    executor,
                    polls: 0,
                    busy_nanoseconds: busy,
                    idle_nanoseconds: idle,
                    started_nanoseconds: 0,
                    timestamp_nanoseconds: seconds * SECOND,
                })
                .collect(),
        }
    }

    #[test]
    fn missing_metrics_are_unavailable_and_drop_the_baseline() {
        let mut sampler = Sampler::default();
        assert_eq!(sampler.sample(None), Load::Unavailable);
        let first = snapshot(1, &[(1, 0, None)]);
        assert_eq!(sampler.sample(Some(&first)), Load::Measuring);
        assert_eq!(sampler.sample(None), Load::Unavailable);
        assert_eq!(sampler.sample(Some(&first)), Load::Measuring);
    }

    #[test]
    fn loads_use_idle_time_when_measured() {
        let mut sampler = Sampler::default();
        sampler.sample(Some(&snapshot(1, &[(1, 0, Some(0)), (2, 0, None)])));
        let next = snapshot(
            2,
            &[(1, SECOND / 10, Some(SECOND / 2)), (2, SECOND / 10, None)],
        );
        assert_eq!(
            sampler.sample(Some(&next)),
            Load::Measured {
                total: 300,
                executors: &[Some(500), Some(100)]
            }
        );
    }

    #[test]
    fn disappeared_and_new_executors_do_not_count() {
        let mut sampler = Sampler::default();
        sampler.sample(Some(&snapshot(1, &[(1, 0, None), (2, 0, None)])));
        let next = snapshot(2, &[(2, SECOND / 4, None), (3, SECOND, None)]);
        assert_eq!(
            sampler.sample(Some(&next)),
            Load::Measured {
                total: 250,
                executors: &[Some(250), None]
            }
        );
    }

    #[test]
    fn a_forced_refresh_keeps_the_last_loads_and_baseline() {
        let mut sampler = Sampler::default();
        sampler.sample(Some(&snapshot(1, &[(1, 0, None)])));
        sampler.sample(Some(&snapshot(2, &[(1, SECOND / 2, None)])));
        let mut early = snapshot(2, &[(1, SECOND / 2 + 1000, None)]);
        early.timestamp_nanoseconds += 1000;
        early.executors[0].timestamp_nanoseconds += 1000;
        assert_eq!(
            sampler.sample(Some(&early)),
            Load::Measured {
                total: 500,
                executors: &[Some(500)]
            }
        );
        assert_eq!(
            sampler.sample(Some(&snapshot(3, &[(1, SECOND, None)]))),
            Load::Measured {
                total: 500,
                executors: &[Some(500)]
            }
        );
    }
}
