# 0013. Link guests with byte-sized memory pages and a 32 KiB stack

- Status: Superseded by [0037](0037-per-application-guest-stack.md)
- Date: 2026-11-24
- Source: Recorded (https://github.com/xila-project/applications/pull/192)
- Crates: all
- Review trigger: a guest's measured peak stack passes 32 KiB, or a runtime without custom page sizes must run the guests

## Context

Wasm linear memory grows in 64 KiB pages. A guest that needs only 40 KiB still reserves 128 KiB (stack plus data rounded up to whole pages). That is a large share of a 256 KB device.

## Decision

The shared guest build script `tools/wasm_guest_build` links every guest of this repository. It uses 1-byte linear memory pages (`--page-size=1`, the custom page sizes proposal). It sets a 32 KiB stack (`-zstack-size=32768`). It declares a maximum (`--max-memory`) per application. The pinned Rust 1.97.0 bundles LLD 22.1.6, which accepts `--page-size=1`, and wasi-libc honours the linked page size in its allocator and `sbrk` (pull request #192). The proposal permits only 1-byte and 65,536-byte pages. The stack sits first in linear memory, so an overflow traps instead of corrupting data. The host validates and executes custom page sizes in both translation modes. And `build:applications` passes `--enable-custom-page-sizes` to the pinned `wasm-opt`. Third-party guests opt in with the same linker arguments, documented in `executables/wasm/README.md`.

## Impact on the design priorities

- RAM: measured initial linear memory drops by 24 to 68 percent per guest. For example Synth drops from 131,072 B to 41,328 B. The total across the seven guests of that date drops from 983,040 B to 452,848 B. Device RAM was not profiled.
- Flash memory: no change to the module size. Binaryen keeps the custom memory type with the flag.
- CPU time: no change.
- Security and stability: the stack-first layout turns overflow into a trap. Peak stack use measured in host tests is at most 11.3 KiB for the bundled guests. And 16 to 20 KiB for the calculator's deepest nesting. So 32 KiB keeps about a 1.6x margin on the worst case.
- Maintainability: one build script sets the flags for all guests, tests and release packages.

## Alternatives that were rejected

- Keeping 64 KiB pages: rejected. It rounds every small guest up to a full page.
- A smaller stack (16 KiB or 8 KiB): rejected. The calculator's deepest nested expression traps at 16 KiB.
- Raising the stack per guest beyond 32 KiB: not proposed. A guest with a deeper call chain can raise `-zstack-size` itself.

## Consequences

Validators must enable custom page sizes too (`wasm-tools validate --features=...,custom-page-sizes`). A runtime without the proposal rejects these modules. The README documents the `--page-size=65536` opt-out. Wasmi 2.0.2 fixes a one-byte-page off-by-one (pull request #195).

## References

- [applications#192](https://github.com/xila-project/applications/pull/192)
- `tools/wasm_guest_build`
- `executables/wasm/README.md` section "Guest linear memory"
- `executables/wasm/src/host/engine.rs`
