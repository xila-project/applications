# 0023. Give guests task metrics as fixed-size records

- Status: Accepted
- Date: 2026-12-02
- Source: Recorded (this record and the pull request that adds it)
- Crates: `xila-task-metrics`, `xila-wasm`, `xila-activity`
- Review trigger: Guests need more records or task names, or a permission model must restrict which tasks a guest sees

[0025](0025-limit-guest-task-metrics.md) updates the record layouts, access
policy and sampling limit.

## Context

Core collects cumulative counters for each executor and task behind its
`metrics` feature. Native applications call `sample_metrics` directly. Guests need
the same counters. Loads come from the difference of two samples, and Activity
and guests must compute them in the same way.

## Decision

Add one host import, `host.xila_task_metrics`. The guest passes a header and two
buffers in its own memory, and the host writes fixed-size records into them. The
header counts all executors and tasks. The host writes at most four executor
records and 32 task records. Status 3 reports a host without metrics. Status 4
reports a busy sample. Both leave the guest buffers unchanged. Before
sampling, the host rejects buffers that overlap or extend outside guest memory.

The host replaces executor addresses with opaque identifiers. An identifier
stays stable across consecutive samples that contain the same executor.

Define the records and the load arithmetic once, in the dependency-free crate
`libraries/task_metrics`. The host, the guest API and Activity use it.

The records omit task names. Every guest can read the task counters that fit
in the sample. The per-task grant decision is pending in xila-project/core#1045.

## Impact on the design priorities

The host shares one fixed cache across guests and samples at most once per
50 ms. The record limits bound the RAM cost of the cache and the work per
call. Sampling needs no allocation. Guest buffers use 32 bytes per executor
and 24 bytes per task. The `xila-wasm/task_metrics` feature includes the
sampler and its cache and enables Core task metrics. Without this feature,
the Wasm host archive excludes the cache. The import returns status 3
without reading guest memory. Executor addresses stay on the host.

## Alternatives that were rejected

A call that returns a text or JSON document needs a parser in the guest and
allocations on both sides. A call for each executor or task needs an index that
stays valid between calls. Task names need a variable-length layout. A graphics
call number would make non-graphical guests depend on graphics.

## Consequences

A guest that imports the call does not load on a host without the import. A
change of a record layout changes the binary interface: rebuild host and guests
together. Guests can observe how busy other tasks are.
