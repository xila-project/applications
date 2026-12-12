# 0014. Shrink release guests with a size profile and wasm-opt

- Status: Accepted. Rejection of `-Z build-std` superseded by [0036](0036-standard-library-for-size-and-immediate-abort.md).
- Date: 2026-11-24
- Source: Recorded (https://github.com/xila-project/applications/pull/190, https://github.com/xila-project/applications/issues/14)
- Crates: all
- Review trigger: a measured execution-time or fuel regression under Wasmi for the same workloads (issue #14)

## Context

Guest binaries ship inside `.xpk` archives on small LittleFS partitions, and download size matters on slow links. Issue #14 asked for a measured comparison of size-optimized and speed-optimized release profiles.

## Decision

The `release-wasm` Cargo profile keeps `opt-level = "s"`, fat LTO and `strip = true`. It adds `codegen-units = 1` and `panic = "abort"`. `mise run build:applications` then runs the pinned `wasm-opt -Oz --strip-debug --strip-dwarf --strip-producers`. It enables only the WebAssembly proposals that `src/host/engine.rs` enables (record 0008). Guests avoid `core::fmt::float`. `f64`/`f32` formatting is replaced with integer or fixed-point formatting. That drops about 11 KiB of float-formatting code per application.

## Impact on the design priorities

- RAM: no change.
- Flash memory: measured across the seven guests of that date. The total `.wasm` size drops from 845,999 B to 689,548 B (18.5 percent). The uncompressed `.xpk` total is 727,040 B.
- CPU time: `opt-level = "s"` keeps runtime speed. Guests run under Wasmi, so instruction count still affects fuel use. No speed regression was measured. Issue #14 keeps the execution-time, fuel and frame-time comparison of the same guest workloads open.
- Security and stability: `wasm-opt` runs with exactly the enabled proposals. Every output is validated with `wasm-tools validate`.
- Maintainability: one profile and one optimizer invocation in one mise task.

## Alternatives that were rejected

- `opt-level = "z"`: larger than `"s"` for five of seven guests before `wasm-opt`, and slower at runtime.
- `opt-level = 3`: 813,461 B total after `wasm-opt`, larger than the chosen profile.
- `-C target-feature=+tail-call,+extended-const` in guests: rejected. It grew the total by 471 B after `wasm-opt` (pull request #190).
- `wasm-opt --converge`: only 740 B more across all guests for extra build time.
- A custom `#[global_allocator]`: `wasi-libc` still links `dlmalloc` for startup preopens and standard I/O. So it saved only 2,933 B and would duplicate heap management.
- Nightly `panic_immediate_abort` or `-Z build-std`: not allowed under the pinned Rust 1.97.0 toolchain.

## Consequences

`release-wasm` is the size-oriented profile for constrained deployments. The measurement method (baseline versus branch, before and after `wasm-opt`) is documented in issue #14 for future profile changes.

## References

- [applications#190](https://github.com/xila-project/applications/pull/190)
- [applications#14](https://github.com/xila-project/applications/issues/14)
- `Cargo.toml` (`[profile.release-wasm]`)
- `mise.toml` (`build:applications`)
