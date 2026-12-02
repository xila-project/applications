# 0023. Give guests task metrics as fixed-size records

- Status: Accepted
- Date: 2026-12-02
- Source: Recorded (this record and the pull request that adds it)
- Crates: `xila-task-metrics`, `xila-wasm`, `xila-activity`
- Review trigger: Core gets an allocation-free way to read metrics, guests need task names, or a permission model must restrict which tasks a guest sees

## Context

Core collects cumulative counters for each executor and task behind its
`metrics` feature. Native applications call `get_metrics` directly. Guests need
the same counters. Loads come from the difference of two samples, and Activity
and guests must compute them in the same way.

## Decision

Add one host import, `host.xila_task_metrics`. The guest passes a header and two
buffers in its own memory, and the host writes fixed-size records into them. The
header counts all executors and tasks, so a guest can detect a short buffer.
Status 3 reports a host without metrics. The host replaces each executor address
with a number local to the guest.

Define the records and the load arithmetic once, in the dependency-free crate
`libraries/task_metrics`. The host, the guest API and Activity use it.

Records contain no task names. Every guest can read the counters of every task.

## Impact on the design priorities

The host allocates no transfer buffer and keeps one word for each executor in
each guest that uses the call. A guest chooses the size of its buffers: 32 bytes
for each executor and 24 bytes for each task. Core's `get_metrics` still
allocates a snapshot with every task name for each call. A host built without
metrics returns before it reads guest memory and does not link the code that
writes records. Executor addresses of the host do not reach guests.

## Alternatives that were rejected

A call that returns a text or JSON document needs a parser in the guest and
allocations on both sides. A call for each executor or task needs an index that
stays valid between calls. Task names need a variable-length layout. A graphics
call number would make non-graphical guests depend on graphics.

## Consequences

A guest that imports the call does not load on a host without the import. A
change of a record layout changes the binary interface: rebuild host and guests
together. Guests can observe how busy other tasks are.
