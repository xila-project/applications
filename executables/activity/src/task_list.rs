//! The busiest tasks, from the task records of two consecutive samples.
//!
//! The list keeps the task records of one sample (32 bytes for each task, 1 KiB
//! at most) and five rows of about 48 bytes. It stores no task name for tasks
//! outside the rows. Core returns a task name as an owned string, so the list
//! asks for the name of a task only when the task enters a row, never on a
//! refresh that keeps the row.

use crate::model::load_percent;
use xila::task::metrics::ENABLED;
use xila_task_metrics::{TASK_RECORD_LIMIT, TaskRecord, task_shares};

/// Number of tasks the list shows.
pub const ROWS: usize = 5;
/// Longest task name the list keeps, in bytes. Longer names are cut.
pub const NAME_BYTES: usize = 24;
/// Number of task records Activity reads from one sample. Core numbers tasks in
/// identifier order, so a system with more tasks hides the last ones.
pub const CAPACITY: usize = if ENABLED || cfg!(test) {
    TASK_RECORD_LIMIT
} else {
    0
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    identifier: u32,
    generation: u64,
    /// Share of the executor time of the task, in thousandths.
    pub share: u16,
    name: [u8; NAME_BYTES],
    name_length: u8,
    named: bool,
}

impl Row {
    const EMPTY: Self = Self {
        identifier: 0,
        generation: 0,
        share: 0,
        name: [0; NAME_BYTES],
        name_length: 0,
        named: false,
    };

    pub fn identifier(&self) -> u32 {
        self.identifier
    }

    /// The name of the task, or `None` when Core returned no name or the name is empty.
    pub fn name(&self) -> Option<&str> {
        core::str::from_utf8(&self.name[..usize::from(self.name_length)])
            .ok()
            .filter(|name| !name.is_empty())
    }
}

impl Default for Row {
    fn default() -> Self {
        Self::EMPTY
    }
}

/// The busiest tasks of the last window.
pub struct TaskList {
    previous: [TaskRecord; CAPACITY],
    previous_count: usize,
    previous_timestamp: u64,
    /// A first sample gives no shares: tasks need two samples.
    baseline: bool,
    shares_computed: bool,
    rows: [Row; ROWS],
    row_count: usize,
}

impl Default for TaskList {
    fn default() -> Self {
        Self {
            previous: [TaskRecord::default(); CAPACITY],
            previous_count: 0,
            previous_timestamp: 0,
            baseline: false,
            shares_computed: false,
            rows: [Row::EMPTY; ROWS],
            row_count: 0,
        }
    }
}

impl TaskList {
    /// True when the rows come from two samples.
    pub fn ready(&self) -> bool {
        self.shares_computed
    }

    /// Rows in decreasing order of share. A row has at least one percent.
    pub fn rows(&self) -> &[Row] {
        &self.rows[..self.row_count]
    }

    /// Forget every sample, such as after a sample reports no metrics.
    pub fn reset(&mut self) {
        self.previous_count = 0;
        self.baseline = false;
        self.shares_computed = false;
        self.row_count = 0;
    }

    /// Takes the task records of a sample. `timestamp` is the clock value of
    /// the sample. At most [`CAPACITY`] records are used.
    pub fn update(&mut self, timestamp: u64, tasks: &[TaskRecord]) {
        // Without task metrics `CAPACITY` is zero.
        #[allow(clippy::unnecessary_min_or_max)]
        let tasks = &tasks[..tasks.len().min(CAPACITY)];
        let mut shares = [0u16; CAPACITY];
        if self.baseline {
            task_shares(
                &self.previous[..self.previous_count],
                tasks,
                timestamp.saturating_sub(self.previous_timestamp),
                &mut shares,
            );
            self.shares_computed = true;
        }
        self.select(tasks, &shares);
        self.previous[..tasks.len()].copy_from_slice(tasks);
        self.previous_count = tasks.len();
        self.previous_timestamp = timestamp;
        self.baseline = true;
    }

    /// Identifier of the task in row `index` when the row has no name yet.
    pub fn unnamed(&self, index: usize) -> Option<u32> {
        self.rows()
            .get(index)
            .filter(|row| !row.named)
            .map(|row| row.identifier)
    }

    /// Stores the name of row `index`, or marks the row as without name.
    pub fn set_name(&mut self, index: usize, name: Option<&str>) {
        let Some(row) = self.rows[..self.row_count].get_mut(index) else {
            return;
        };
        let name = name.unwrap_or("");
        let mut length = name.len().min(NAME_BYTES);
        while !name.is_char_boundary(length) {
            length -= 1;
        }
        row.name[..length].copy_from_slice(&name.as_bytes()[..length]);
        row.name_length = length as u8;
        row.named = true;
    }

    /// Chooses the rows. A task that keeps its row, or moves to another one,
    /// keeps its name.
    fn select(&mut self, tasks: &[TaskRecord], shares: &[u16; CAPACITY]) {
        let mut rows = [Row::EMPTY; ROWS];
        let mut taken = [false; CAPACITY];
        let mut count = 0;
        while count < ROWS {
            // The largest share first. The lowest identifier wins a tie.
            let best = (0..tasks.len())
                .filter(|&index| !taken[index] && load_percent(shares[index]) > 0)
                .max_by(|&first, &second| {
                    shares[first]
                        .cmp(&shares[second])
                        .then(tasks[second].identifier.cmp(&tasks[first].identifier))
                });
            let Some(index) = best else {
                break;
            };
            taken[index] = true;
            let task = &tasks[index];
            let mut row = Row {
                identifier: task.identifier,
                generation: task.generation,
                share: shares[index],
                ..Row::EMPTY
            };
            if let Some(old) = self.rows().iter().find(|old| {
                old.named && old.identifier == row.identifier && old.generation == row.generation
            }) {
                row.name = old.name;
                row.name_length = old.name_length;
                row.named = true;
            }
            rows[count] = row;
            count += 1;
        }
        self.rows = rows;
        self.row_count = count;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xila_task_metrics::NO_EXECUTOR;

    const SECOND: u64 = 1_000_000_000;

    fn task(identifier: u32, generation: u64, busy: u64) -> TaskRecord {
        TaskRecord {
            busy_nanoseconds: busy,
            identifier,
            reserved: 0,
            generation,
            executor: 1,
        }
    }

    #[test]
    fn a_first_sample_has_no_rows_and_is_not_ready() {
        let mut list = TaskList::default();
        assert!(!list.ready());
        list.update(SECOND, &[task(1, 1, 0)]);
        assert!(!list.ready());
        assert!(list.rows().is_empty());
    }

    #[test]
    fn rows_are_the_busiest_tasks_and_ties_keep_the_lowest_identifier_first() {
        let mut list = TaskList::default();
        list.update(SECOND, &[task(1, 1, 0), task(2, 1, 0), task(3, 1, 0)]);
        list.update(
            2 * SECOND,
            &[
                task(1, 1, SECOND / 10),
                task(2, 1, SECOND / 2),
                task(3, 1, SECOND / 10),
            ],
        );
        let rows = list
            .rows()
            .iter()
            .map(|row| (row.identifier(), row.share))
            .collect::<alloc::vec::Vec<_>>();
        assert_eq!(rows, [(2, 500), (1, 100), (3, 100)]);
    }

    #[test]
    fn idle_tasks_and_tasks_without_executor_have_no_row() {
        let mut list = TaskList::default();
        let adopted = TaskRecord {
            executor: NO_EXECUTOR,
            ..task(9, 1, 0)
        };
        list.update(SECOND, &[task(1, 1, 0), task(2, 1, 0), adopted]);
        let busy = TaskRecord {
            busy_nanoseconds: SECOND,
            ..adopted
        };
        // 4 thousandths round to 0 %, below the smallest percentage shown.
        list.update(2 * SECOND, &[task(1, 1, 0), task(2, 1, SECOND / 250), busy]);
        assert!(list.ready());
        assert!(list.rows().is_empty());
    }

    #[test]
    fn the_list_shows_at_most_five_rows() {
        let mut list = TaskList::default();
        let before = core::array::from_fn::<_, 8, _>(|index| task(index as u32 + 1, 1, 0));
        list.update(SECOND, &before);
        let after = core::array::from_fn::<_, 8, _>(|index| {
            task(index as u32 + 1, 1, SECOND / 100 * (index as u64 + 1))
        });
        list.update(2 * SECOND, &after);
        let rows = list
            .rows()
            .iter()
            .map(Row::identifier)
            .collect::<alloc::vec::Vec<_>>();
        assert_eq!(rows, [8, 7, 6, 5, 4]);
    }

    #[test]
    fn a_reused_identifier_is_a_new_task_without_the_old_name() {
        let mut list = TaskList::default();
        list.update(SECOND, &[task(1, 1, 0)]);
        list.update(2 * SECOND, &[task(1, 1, SECOND / 2)]);
        assert_eq!(list.unnamed(0), Some(1));
        list.set_name(0, Some("shell"));
        assert_eq!(list.unnamed(0), None);
        list.update(3 * SECOND, &[task(1, 1, SECOND)]);
        assert_eq!(list.rows()[0].name(), Some("shell"));
        list.update(4 * SECOND, &[task(1, 2, SECOND / 2)]);
        list.update(5 * SECOND, &[task(1, 2, SECOND)]);
        assert_eq!(list.rows()[0].name(), None);
        assert_eq!(list.unnamed(0), Some(1));
    }

    #[test]
    fn a_name_moves_with_its_task_and_is_cut_at_a_character_boundary() {
        let mut list = TaskList::default();
        list.update(SECOND, &[task(1, 1, 0), task(2, 1, 0)]);
        list.update(
            2 * SECOND,
            &[task(1, 1, SECOND / 4), task(2, 1, SECOND / 2)],
        );
        list.set_name(0, Some("second"));
        // Thirteen two-byte characters are 26 bytes. The cut keeps twelve.
        list.set_name(1, Some("ééééééééééééé"));
        assert_eq!(list.rows()[1].name().map(str::len), Some(NAME_BYTES));
        list.update(
            3 * SECOND,
            &[task(1, 1, SECOND), task(2, 1, SECOND / 2 + SECOND / 10)],
        );
        // Task 1 is now the busiest and task 2 the second.
        assert_eq!(list.rows()[0].identifier(), 1);
        assert_eq!(list.rows()[0].name(), Some("éééééééééééé"));
        assert_eq!(list.rows()[1].name(), Some("second"));
    }

    #[test]
    fn reset_forgets_the_baseline() {
        let mut list = TaskList::default();
        list.update(SECOND, &[task(1, 1, 0)]);
        list.update(2 * SECOND, &[task(1, 1, SECOND / 2)]);
        list.reset();
        assert!(!list.ready());
        assert!(list.rows().is_empty());
    }
}
