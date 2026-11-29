# 0001. Run WebAssembly guests with Wasmi

- Status: Accepted
- Date: 2025-10-21
- Source: Inferred
- Crates: xila-wasm
- Review trigger: a measured size, RAM or execution-time comparison against another engine on a 256 KB target

## Context

No recorded decision was found. This record is inferred from the code and the history. It states the probable reasons, not a recorded decision. Xila ran WebAssembly guests first with WAMR (commits from 2024 in the Core history, `wamr-rust-sdk`). The first commit that names Wasmi in the available history is `56a49108` (2025-10-21, "add wasm support 2"). Core then moved the runtime to Wasmi 2.0.0 in `e988fd30` (2026-10-14, core#287). The runtime now lives in this repository. `executables/wasm/README.md` states that the Wasmi-based runtime "replaces the original WAMR implementation".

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
- Wasmtime or Wasmer: not adopted. They carry more host code and were not evaluated in a recorded comparison. This record does not claim a measurement against them.

## Consequences

Upgrading Wasmi can change fuel costs, memory bugs or accepted modules. The accepted feature set is pinned in code. Upgrades are reviewed (pull requests #195, #29).

## References

- `executables/wasm/README.md`
- `executables/wasm/src/host/engine.rs`
- `executables/wasm/Cargo.toml` (`wasmi` with default features disabled)
- Core history commits `56a49108` (2025-10-21) and `e988fd30` (2026-10-14, core#287)
