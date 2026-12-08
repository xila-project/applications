# 0028. Name tasks and count devices in the native Activity application only

- Status: Accepted
- Date: 2026-12-06
- Source: Recorded (https://github.com/xila-project/applications/issues/311, https://github.com/xila-project/applications/issues/312)
- Crates: `xila-activity`
- Review trigger: A guest needs task names or a device list, or Core adds a call that returns a task name without an allocation or a call that counts devices

## Context

Activity showed the number of registered tasks and no task list. It showed no
device information. Issue 311 asked for a task list, and asked how a guest can
read task names. Issue 312 asked for a Core interface that lists devices.

Activity is a native application. It calls Core directly and needs no host
import. Record [0023](0023-task-metrics-as-fixed-size-records.md) leaves task
names out of the guest records. Record
[0025](0025-limit-guest-task-metrics.md) withholds per-task records from guests
unless a trusted native launcher grants them.

## Decision

Activity lists the five busiest tasks. A task needs at least one percent of
its executor time in the last window to appear. The share comes from
`task_shares` in `libraries/task_metrics`, from the same sample as the executor
loads. Activity reads at most 32 task records, the limit of the guest call.
Activity keeps 32 bytes for each of them between two samples (1 KiB) and
about 240 bytes for the five rows. The sample uses about 2.6 KiB of stack
while it runs (32 Core records of about 48 bytes and 32 records of 32 bytes).

Core returns a task name as an owned string. Activity asks for the name of a
task when the task enters a row and keeps at most 24 bytes of it. A refresh that
keeps the row asks for nothing. The pair of identifier and generation decides
whether a row is the same task.

Activity counts devices by reading the two directory levels of `/devices`.
It counts every five seconds, not at each refresh. Core has no device counter.
The directory layout is the interface that Core documents: `/devices/<class>/<name>`.

Do not add a guest host call for task names or devices now. No guest needs one.
When a guest needs task names, add a separate call that returns one name for one
task identifier in a fixed buffer, and apply the per-task grant of record 0025.
Do not extend the fixed task record with a name. A guest then never holds an
unbounded string or list from one call.

## Impact on the design priorities

- RAM: 1.3 KiB of state in the application and about 2.6 KiB of transient stack for the task list. The task list rebuilds its two texts in buffers that it keeps. A label with an unchanged text allocates nothing. With task metrics off the arrays have length zero. The device count allocates one short string for each directory entry while it runs, every five seconds.
- Flash memory: no host change and no new import. The new code is in the Activity application only.
- CPU time: one sample for executors and tasks instead of one for executors. The selection of five rows takes about 160 comparisons.
- Security and stability: the list shows tasks of every user, as the native application can read them through Core. No guest gains access. The name lookup fails without effect when a task ends between the sample and the lookup, and the row then shows the identifier.
- Maintainability: the task list is one module with unit tests. The sampler keeps one code path for the window.

## Alternatives that were rejected

- A host call that returns task names to every guest: rejected. Nothing needs it, and it adds flash to the Wasm host and a variable-length layout that record 0023 avoids.
- A name in every task record: rejected. It would enlarge every task record by the size of a name, and it would reveal names to guests that have no grant.
- Counting devices at each refresh: rejected. The device set changes rarely and each pass allocates a string for every entry.
- A Core device registry call: not available now. It is worth adding when other applications need the count.

## Consequences

Activity cannot show more than 32 tasks. Core numbers tasks in identifier order, so
a system with more tasks hides the tasks with the highest identifiers. The
five-second device count can lag behind a registration by up to five seconds.
A Core accessor that copies a task name into a caller buffer would remove the
only allocation on the refresh path.

## References

- [applications#311](https://github.com/xila-project/applications/issues/311)
- [applications#312](https://github.com/xila-project/applications/issues/312)
- `executables/activity/src/task_list.rs`
- `executables/activity/src/devices.rs`
