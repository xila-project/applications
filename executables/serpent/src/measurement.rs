//! Statistics of the `--measure` option.

use core::fmt;

/// Count, total and maximum of a series of values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Series {
    count: u32,
    total: u64,
    maximum: u32,
}

impl Series {
    pub fn record(&mut self, value: u32) {
        self.count = self.count.saturating_add(1);
        self.total = self.total.saturating_add(u64::from(value));
        self.maximum = self.maximum.max(value);
    }

    pub fn count(&self) -> u32 {
        self.count
    }

    /// Return the average rounded down, or 0 for an empty series.
    pub fn average(&self) -> u32 {
        self.total
            .checked_div(u64::from(self.count))
            .map_or(0, |average| average as u32)
    }

    pub fn maximum(&self) -> u32 {
        self.maximum
    }
}

/// The measurements of a session. Time values are in microseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Measurement {
    /// Time of the game rules for one tick.
    pub logic: Series,
    /// Time of the graphics updates for one tick.
    pub update: Series,
    /// Number of graphics calls for one tick.
    pub calls: Series,
}

impl Measurement {
    pub fn record_tick(&mut self, logic_microseconds: u32, update_microseconds: u32, calls: u32) {
        self.logic.record(logic_microseconds);
        self.update.record(update_microseconds);
        self.calls.record(calls);
    }

    pub fn ticks(&self) -> u32 {
        self.logic.count()
    }
}

impl fmt::Display for Measurement {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "ticks: {}", self.ticks())?;
        writeln!(
            formatter,
            "game logic per tick: average {} us, maximum {} us",
            self.logic.average(),
            self.logic.maximum()
        )?;
        writeln!(
            formatter,
            "object update per tick: average {} us, maximum {} us",
            self.update.average(),
            self.update.maximum()
        )?;
        write!(
            formatter,
            "graphics calls per tick: average {}, maximum {}",
            self.calls.average(),
            self.calls.maximum()
        )
    }
}
