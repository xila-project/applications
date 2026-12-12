# 0001. Run WebAssembly guests with Wasmi

- Status: Superseded by [0043](0043-run-guests-with-wamr-classic-by-default.md)
- Date: 2026-10-12
- Source: Recorded (https://github.com/xila-project/core/pull/247, https://github.com/xila-project/core/issues/123, https://github.com/xila-project/applications/issues/26)
- Crates: xila-wasm
- Review trigger: a measured size, RAM or execution-time comparison against another engine on a 256 KB target

## Context

Xila ran WebAssembly guests first with WAMR. FFI experiments started in November 2023, and `wamr-rust-sdk` was adopted in April 2024 (commit `20467f46`). Xila used its own fork from October 2024 while waiting for an upstream pull request (commit `5b21e408`). The `virtual_machine` module built on WAMR landed in core#99 (2025-10-21, commit `56a49108`, "add wasm support 2"). A parallel `wasm_2` executable tried Wasmi from 2026-06-28 on a draft branch (commit `a21efaf6`). Pull request core#247 (issue core#123, 2026-10-12) replaced WAMR with Wasmi under the `wasm` executable name (commit `ac94cc85`). Core then migrated the runtime to Wasmi 2.0.0 in core#287 (2026-10-14, commit `e988fd30`). Issue applications#26 records the decision to keep this small `no_std` interpreter and not swap engines for epoch interruption. The runtime now lives in this repository (record 0002). `executables/wasm/README.md` states that the Wasmi-based runtime "replaces the original WAMR implementation".

## Decision

The `wasm` executable runs guests with Wasmi 2, an interpreter written in Rust. The host build disables Wasmi's default features for `no_std` targets. It keeps validation and automatic dispatch enabled. Each guest runs in its own `Engine`, `Module`, `Linker` and `Store`. No runtime is cached between guests.

## Impact on the design priorities

- RAM: Wasmi is `no_std` capable and allocates through the platform allocator. One runtime serves native and browser hosts. Not measured separately.
- Flash memory: a pure-Rust interpreter avoids the C runtime and build chain of WAMR. The accepted feature set is written out in `src/host/engine.rs` (record 0008). That keeps unneeded Wasmi features out of the build.
- CPU time: guests run interpreted or translated by Wasmi, metered by fuel (record 0008). Not measured against another engine.
- Security and stability: Wasmi validates every module before execution. The host bounds guest memory and time with fuel slices and reserved memory (records 0013, 0015).
- Maintainability: one Rust engine with no C dependency in the firmware build.

## Alternatives that were rejected

- WAMR: rejected in favor of a pure-Rust engine. It builds with the Xila toolchain and fits `no_std` hosts.
- Wasmtime or Wasmer: not adopted. They carry more host code and were not evaluated in a recorded comparison. This record does not claim a measurement against them. The investigation of issue #26 (2026-10-21) also records that Wasmtime's epoch interruption cannot simply be enabled in Wasmi 2, and that the small `no_std` interpreter must not be replaced merely to get it.

## Consequences

Upgrading Wasmi can change fuel costs, memory bugs or accepted modules. The accepted feature set is pinned in code. Upgrades are reviewed (pull requests #195, #29). Issue #26 keeps the engine choice: epoch interruption is not a reason to replace the interpreter.

## References

- [core#247](https://github.com/xila-project/core/pull/247)
- [core#123](https://github.com/xila-project/core/issues/123)
- [core#287](https://github.com/xila-project/core/pull/287)
- [applications#26](https://github.com/xila-project/applications/issues/26)
- `executables/wasm/README.md`
- `executables/wasm/src/host/engine.rs`
- `executables/wasm/Cargo.toml` (`wasmi`)
- Core commits `ac94cc85`, `56a49108`, `e988fd30`
