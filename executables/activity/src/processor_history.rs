use crate::{load::ExecutorLoad, model::load_percent};
use alloc::boxed::Box;

/// Number of samples in both Activity charts.
pub const HISTORY: usize = 60;
/// Limit chart memory and drawing time. The labels still show every executor.
pub const MAXIMUM_SERIES: usize = 4;
pub const MAXIMUM_PERCENT: u8 = 100;
pub const MISSING: u8 = u8::MAX;

#[derive(Default)]
pub struct History {
    pub series: [Option<Box<Series>>; MAXIMUM_SERIES],
}

impl History {
    pub fn record(&mut self, loads: &[ExecutorLoad]) {
        for series in &mut self.series {
            if series
                .as_ref()
                .is_some_and(|series| !loads.iter().any(|load| load.executor == series.executor))
            {
                *series = None;
            }
        }

        for load in loads {
            let slot = self
                .slot(load.executor)
                .or_else(|| self.series.iter().position(Option::is_none));
            if let Some(slot) = slot {
                let series = self.series[slot].get_or_insert_with(|| {
                    Box::new(Series {
                        executor: load.executor,
                        samples: [MISSING; HISTORY],
                        next: 0,
                    })
                });
                series.samples[usize::from(series.next)] = load.load.map_or(MISSING, load_percent);
                series.next = (series.next + 1) % HISTORY as u8;
            }
        }
    }

    pub fn slot(&self, executor: usize) -> Option<usize> {
        self.series.iter().position(|series| {
            series
                .as_ref()
                .is_some_and(|series| series.executor == executor)
        })
    }
}

pub struct Series {
    executor: usize,
    samples: [u8; HISTORY],
    next: u8,
}

impl Series {
    pub fn samples(&self) -> impl Iterator<Item = u8> + '_ {
        let (old, new) = self.samples.split_at(usize::from(self.next));
        new.iter().chain(old).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn load(executor: usize, percent: u8) -> ExecutorLoad {
        ExecutorLoad {
            executor,
            load: Some(u16::from(percent) * 10),
        }
    }

    #[test]
    fn ring_keeps_the_latest_sixty_samples_in_order() {
        let mut history = History::default();
        for percent in 0..=70 {
            history.record(&[load(7, percent)]);
        }
        let series = history.series[0].as_ref().unwrap();
        assert_eq!(
            series.samples().collect::<Vec<_>>(),
            (11..=70).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_new_executor_starts_empty_and_a_missing_executor_loses_its_history() {
        let mut history = History::default();
        history.record(&[load(1, 25), load(2, 50)]);
        history.record(&[
            load(2, 70),
            ExecutorLoad {
                executor: 3,
                load: None,
            },
        ]);
        let new = history.series[0].as_ref().unwrap();
        assert_eq!(new.executor, 3);
        assert!(new.samples().all(|sample| sample == MISSING));
        let unchanged = history.series[1].as_ref().unwrap();
        assert_eq!(
            unchanged.samples().skip(HISTORY - 2).collect::<Vec<_>>(),
            [50, 70]
        );

        history.record(&[load(1, 80)]);
        let returning = history.series[0].as_ref().unwrap();
        assert_eq!(returning.samples().nth(HISTORY - 2), Some(MISSING));
        assert_eq!(returning.samples().last(), Some(80));
        assert!(history.series[1].is_none());
    }

    #[test]
    fn bound_keeps_live_series_and_admits_waiting_executors_when_space_opens() {
        let mut history = History::default();
        let loads = [
            load(1, 10),
            load(2, 20),
            load(3, 30),
            load(4, 40),
            load(5, 50),
        ];
        history.record(&loads);
        assert_eq!(history.slot(5), None);
        history.record(&[loads[4], loads[0], loads[1], loads[2], loads[3]]);
        assert_eq!(history.slot(5), None);
        history.record(&loads[1..]);
        assert_eq!(history.slot(5), Some(0));
        assert_eq!(history.series.iter().flatten().count(), 4);
    }
}
