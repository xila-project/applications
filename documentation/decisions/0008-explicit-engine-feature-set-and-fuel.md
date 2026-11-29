# 0008. Write the accepted WebAssembly feature set out in the engine, and meter execution with fuel

- Status: Accepted
- Date: 2026-11-13
- Source: Recorded (https://github.com/xila-project/applications/pull/92, `executables/wasm/src/host/engine.rs`, `executables/wasm/README.md`)
- Crates: xila-wasm
- Review trigger: a Wasmi upgrade changes the accepted proposals or the fuel costs, or a guest needs SIMD

## Context

A Wasmi upgrade can silently widen or narrow the WebAssembly proposals a guest may use. An interpreter without a time bound can monopolize the cooperative executor on a slow microcontroller.

## Decision

`src/host/engine.rs` writes the accepted feature set out explicitly. Mutable globals, sign extension, non-trapping float-to-int, multi-value, bulk memory and reference types are enabled. That is exactly what `rustc` and `clang` emit for `wasm32-wasip1`. Tail calls and extended constants are enabled. Memory64 is built only in `memory_64` builds. Multi-memory is disabled because the host ABI addresses the single exported `memory`. Custom page sizes are enabled for the byte-sized pages of record 0013. SIMD, relaxed SIMD and wide arithmetic stay off. The engine enables fuel consumption. Each guest gets a cooperative slice (`--instruction-limit`, default 100,000 fuel). The call runs resumably. `OutOfFuel` yields to the task executor and resumes with at least the fuel the call requires. Fuel sets the slice length, not a total budget.

## Impact on the design priorities

- RAM: no extra guest state. The slice is a number in the store.
- Flash memory: disabling the Wasmi `simd` feature keeps about 433 KB (29 percent) of host code out of the build. It was measured in pull request #92. Disabling memory64 in `memory_32` builds saves about 2 KiB.
- CPU time: one slice per yield keeps the user interface and other tasks responsive on slow targets. Slice timing is not version-stable across Wasmi releases.
- Security and stability: validation is always eager. So a module is accepted or refused as a whole before instantiation. Explicit features stop an engine upgrade from silently accepting new proposals.
- Maintainability: the feature table in the README documents the reason for each row.

## Alternatives that were rejected

- Enabling SIMD: rejected. No bundled guest needs it and it grows the host by about 29 percent.
- Multi-memory: rejected. The host ABI and pointer translation address one exported `memory`.
- Adaptive fuel control (issue #26): not adopted. The fixed quantum stays the default and the investigation remains open.

## Consequences

Guests must stay within the listed proposals. `wasm-opt` runs with exactly these proposals enabled (record 0014). Wasmi upgrades are reviewed against the feature table and the fuel notes.

## References

- [applications#92](https://github.com/xila-project/applications/pull/92)
- [applications#26](https://github.com/xila-project/applications/issues/26)
- `executables/wasm/src/host/engine.rs`
- `executables/wasm/src/host/execution.rs`
- `executables/wasm/README.md` (WebAssembly features table)
