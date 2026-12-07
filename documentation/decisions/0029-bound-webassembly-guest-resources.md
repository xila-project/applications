# 0029. Bound WebAssembly source, linear memory and tables per guest

- Status: Accepted
- Date: 2026-12-07
- Source: Recorded (https://github.com/xila-project/applications/issues/328)
- Crates: xila-wasm
- Review trigger: measurements of heap use at launch and across simultaneous guests

## Context

The source buffer and the fixed linear memory block from record 0015 use
different amounts of memory at different stages of launch. The growth
allowance only limits guests without a declared maximum. Guest tables also
use host heap and can grow independently of linear memory.

## Decision

Set the source, linear memory and table element limits when the board mounts
the runner.
Check file sizes before reading them, for both installed packages and developer
executables. Reserve the source buffer and linear memory block with fallible
allocations. Refuse a guest whose initial linear memory exceeds its limit.
Lower a declared maximum above the board limit to the last whole page that
fits. A guest that can start within the limit can run until its working set
needs more memory. It then gets the ordinary `memory.grow` failure and can
handle it. Refusing the declared maximum, as proposed in
[Core #1052](https://github.com/xila-project/core/issues/1052), would reject
guests that never need that much memory.

Apply the table limit to each table when Wasmi allocates it or grows it.
An oversized initial table prevents instantiation. Growth above the limit
returns `-1`.

## Impact on the design priorities

- RAM: each source buffer is bounded by the source limit plus headroom for
  import rewriting. For a module with a start section, exporting the
  initializer can require a larger source buffer. The allocator can hold
  the old and new buffers at once during the copy. This can briefly use
  about twice the source size. The runner releases the source after
  compilation. Each linear memory block and each table has its own cap.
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

The limits apply per launch. Other interpreter allocations, total heap use
across guests and admission still need measurements and a policy. Issue
#328 tracks that work.
