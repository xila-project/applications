# 0026. Bound WebAssembly source and linear memory per guest

- Status: Accepted
- Date: 2026-12-07
- Source: Recorded (https://github.com/xila-project/applications/issues/328)
- Crates: xila-wasm
- Review trigger: measurements of heap use at launch and across simultaneous guests

## Context

The source buffer and the fixed linear memory block from record 0015 use
different amounts of memory at different stages of launch. The growth
allowance only limits guests without a declared maximum.

## Decision

Set a source limit and a linear memory limit when the board mounts the runner.
Check file sizes before reading them, for both installed packages and developer
executables. Reserve the source buffer and linear memory block with fallible
allocations. Refuse a guest whose initial linear memory exceeds its limit.
Lower its maximum to the limit when necessary.

## Impact on the design priorities

- RAM: each source buffer is bounded by the source limit plus headroom for
  import rewriting. Each guest's linear memory is bounded by the memory limit.
- Flash memory: the runner includes messages for refusals and allocation failures.
- CPU time: file reads check the limit before allocation. The development reader
  probes for one extra byte to detect growth during a read.
- Security and stability: package verification still hashes the bytes passed to
  the compiler. Failed source or linear memory reservations return a launch
  error.
- Maintainability: both source readers use the same size check and reservation.

## Alternatives that were rejected

A single limit for both allocations would force the same cap on two allocations
with different lifetimes and requirements.

## Consequences

These limits apply per launch. They do not account for interpreter allocations
or enforce a total budget across guests. The measurements and admission policy
remain open in issue #328.
