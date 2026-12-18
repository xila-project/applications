# 0051. Offer cooperative task stop controls

- Status: Accepted
- Date: 2026-12-18
- Issue: [Applications #527](https://github.com/xila-project/applications/issues/527)
- Crates: `xila-command-line-shell`, `xila-activity`, `xila-wasm`

## Context

The shell has no view of registered tasks. Activity lists the busiest tasks,
so an idle or blocked program may not appear in that view.

## Decision

Use the task registry for shell enumeration and Activity task selection.
The shell prints one row at a time. Activity selects one task at a time,
independent of metrics. It keeps the handle for the task shown on the screen.
The shell and Activity use the same checked stop operation in Core.

Enable the `process-control` feature by default in both applications.
Boards can leave it out by selecting their Cargo features explicitly.
The feature needs no new permanent state in Core.

## Consequences

The shell reports per-task memory as unavailable until Core can attribute
live allocations by task. WebAssembly checks stop signals at host checks
and interpreter suspension points. A task that does not check signals stops
only when it exits. The shells and the WebAssembly host check; the native
applications Activity, Files, Settings and Terminal do not check yet
([Applications #545](https://github.com/xila-project/applications/issues/545)).
[Core #484](https://github.com/xila-project/core/issues/484) tracks
preemption.
