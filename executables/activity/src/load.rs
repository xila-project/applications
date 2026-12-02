use xila::task::{
    Manager,
    metrics::{ENABLED, ExecutorMetrics, ExecutorMetricsSlot, MetricsError},
};
use xila_task_metrics::{
    EXECUTOR_RECORD_LIMIT, ExecutorRecord, IDLE_UNMEASURED, executor_load, total_load,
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
    /// Loads need a second sample.
    Measuring,
    Measured {
        total: u16,
        /// One entry for each executor of the last sample; `None` for an
        /// executor that appeared during the window.
        executors: &'a [Option<u16>],
    },
}

/// Computes loads from successive samples of executor counters.
#[derive(Default)]
pub struct Sampler {
    previous: [ExecutorRecord; CAPACITY],
    count: usize,
    timestamp: u64,
    loads: [Option<u16>; CAPACITY],
}

impl Sampler {
    pub fn sample(&mut self, manager: &Manager) -> Load<'_> {
        if !ENABLED {
            return Load::Unavailable;
        }
        let mut executors = [ExecutorMetricsSlot::default(); CAPACITY];
        let result = manager.sample_metrics(&mut executors, &mut []);
        let count = result.map_or(0, |sample| sample.executor_count);
        self.update(
            result.map(|sample| sample.timestamp_nanoseconds),
            executors[..count.min(executors.len())]
                .iter()
                .filter_map(ExecutorMetricsSlot::metrics)
                .map(record),
        )
    }

    fn update(
        &mut self,
        timestamp: Result<u64, MetricsError>,
        executors: impl Iterator<Item = ExecutorRecord> + Clone,
    ) -> Load<'_> {
        let timestamp = match timestamp {
            Ok(timestamp) => timestamp,
            Err(MetricsError::Busy) => return self.load(),
            Err(MetricsError::Unavailable) => {
                self.count = 0;
                return Load::Unavailable;
            }
        };
        let window = timestamp.saturating_sub(self.timestamp);
        if self.count == 0 || window >= MINIMUM_WINDOW_NANOSECONDS {
            for (load, current) in self.loads.iter_mut().zip(executors.clone()) {
                *load = self.previous[..self.count]
                    .iter()
                    .find(|previous| previous.executor == current.executor)
                    .and_then(|previous| executor_load(previous, &current));
            }
            self.count = 0;
            for (previous, current) in self.previous.iter_mut().zip(executors) {
                *previous = current;
                self.count += 1;
            }
            self.timestamp = timestamp;
        }
        self.load()
    }

    fn load(&self) -> Load<'_> {
        let executors = &self.loads[..self.count];
        match total_load(executors.iter().copied()) {
            Some(total) => Load::Measured { total, executors },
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
        )
    }

    #[test]
    fn missing_metrics_are_unavailable_and_drop_the_baseline() {
        let mut sampler = Sampler::default();
        assert_eq!(
            sampler.update(Err(MetricsError::Unavailable), core::iter::empty()),
            Load::Unavailable
        );
        assert_eq!(snapshot(&mut sampler, 1, &[(1, 0, None)]), Load::Measuring);
        assert_eq!(
            sampler.update(Err(MetricsError::Unavailable), core::iter::empty()),
            Load::Unavailable
        );
        assert_eq!(snapshot(&mut sampler, 1, &[(1, 0, None)]), Load::Measuring);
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
            Load::Measured {
                total: 300,
                executors: &[Some(500), Some(100)]
            }
        );
    }

    #[test]
    fn disappeared_and_new_executors_do_not_count() {
        let mut sampler = Sampler::default();
        snapshot(&mut sampler, 1, &[(1, 0, None), (2, 0, None)]);
        assert_eq!(
            snapshot(&mut sampler, 2, &[(2, SECOND / 4, None), (3, SECOND, None)]),
            Load::Measured {
                total: 250,
                executors: &[Some(250), None]
            }
        );
    }

    #[test]
    fn busy_and_early_refreshes_keep_the_last_loads_and_baseline() {
        let mut sampler = Sampler::default();
        snapshot(&mut sampler, 1, &[(1, 0, None)]);
        let expected = Load::Measured {
            total: 500,
            executors: &[Some(500)],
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
            sampler.update(Ok(early), core::iter::once(record)),
            expected
        );
        assert_eq!(
            sampler.update(Err(MetricsError::Busy), core::iter::once(record)),
            expected
        );
        assert_eq!(snapshot(&mut sampler, 3, &[(1, SECOND, None)]), expected);
    }
}
