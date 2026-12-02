# 0025. Limit access to guest task metrics

- Status: Accepted
- Date: 2026-12-02
- Source: [Core interface review](https://github.com/xila-project/core/issues/1045) and [WebAssembly resource limits](https://github.com/xila-project/core/issues/1052)
- Review trigger: Core defines manifest capabilities or a board needs a different sampling limit

## Context

Executor totals are sufficient for a guest to show board load. Per-task
counters identify when other software runs. Repeated samples also consume
processor time across the board. The guest interface in [0023](0023-task-metrics-as-fixed-size-records.md)
needs access control and a sampling budget.

## Decision

Give every guest access to executor totals when the host includes metrics.
Require a trusted native launcher to opt in to per-task access with
`LaunchOptions::allow_per_task_metrics`. The grant defaults to off and
applies to one guest instance. Only native launch options set the grant.
Withhold the task records by reporting a zero task count and preserving the
task buffer.

Use the board's monotonic clock. Let each guest obtain one successful
sample per second by default. A board can set a different per-guest interval
through its native launcher. Allow one sampling attempt every 50 ms across
the board, even when Core cannot produce a consistent sample. Return `Busy`
when a limit or contention prevents sampling. These limits bound sampling
work for both one guest and many guests.

Validate the header and both full record ranges before writing to guest
memory. Reject overlapping nonempty ranges. On a nonzero status, preserve all
output bytes. On success, report record version 1. Pair the task identifier
with the full Core registration generation to distinguish reused identifiers.
Keep executor addresses on the host. Match an executor by address and start
time across consecutive host samples and report an opaque identifier.

## Consequences

The sampler uses the existing fixed arrays and does not allocate. The host
and guests must use the versioned record layout. The board limit can return
`Busy` even for a guest's first call. Native programs continue to call Core
directly.
