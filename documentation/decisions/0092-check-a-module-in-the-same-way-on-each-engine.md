# 0092. Check a module in the same way on each engine

- Status: Accepted
- Date: 2026-12-26
- Source: Recorded ([Applications issue 773](https://github.com/xila-project/applications/issues/773))
- Crates: xila-wasm
- Amends: [0008](0008-explicit-engine-feature-set-and-fuel.md), [0029](0029-bound-webassembly-guest-resources.md), [0047](0047-run-guests-with-wamr-classic-by-default.md), [0059](0059-wait-for-devices-in-wasi-descriptor-calls.md)
- Review trigger: a guest toolchain emits a start function or a table without a maximum, or WAMR can stop a start function.

## Context

Record 0047 states that each guest runs on either engine. The WAMR runner
refused modules that the Wasmi runner accepted: a start function, automatic
initializer exports, a table without a maximum and a memory with no whole page.
A package could start on a computer and fail on a board.

## Decision

One check reads each module before both engines. It is the former WAMR check.
The only difference between the engines is the 64-bit memory: Wasmi accepts it
in a `memory_64` build.

The Wasmi runner no longer rewrites the start section into an export.

## Impact on the design priorities

- RAM: a Wasmi launch of a module with a start function no longer grows the
  source buffer. The check allocates nothing that stays.
- Flash memory: the Wasmi firmware loses the start section rewriting and gains
  the check. Not measured.
- CPU time: Wasmi parses the module one more time before it compiles it.
- Security and stability: a table always has a maximum within the board limit.
- Maintainability: one profile for both engines, and less code.

## Alternatives that were rejected

- Accept on WAMR all that Wasmi accepts: WAMR runs a start function in the
  instantiation, which cannot stop.
- Keep the difference and document it: a package developer then finds the
  problem only on a board.

## Consequences

The Wasmi runner refuses modules that it accepted before. Rust and C guests
that the toolchain links as commands have no start function and give each table
a maximum. The engines still differ in the WebAssembly proposals that they run.
