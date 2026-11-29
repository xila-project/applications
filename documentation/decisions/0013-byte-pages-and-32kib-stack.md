# 0013. Link guests with byte-sized memory pages and a 32 KiB stack

- Status: Accepted
- Date: 2026-11-24
- Source: Recorded (https://github.com/xila-project/applications/pull/192)

## Context

Wasm linear memory grows in 64 KiB pages. A guest that needs only 40 KiB still reserves 128 KiB (stack plus data rounded up to whole pages), which is a large share of a 256 KB device.

## Decision

The shared guest build script `tools/wasm_guest_build` links every guest of this repository with 1-byte linear memory pages (`--page-size=1`, the custom page sizes proposal), a 32 KiB stack (`-zstack-size=32768`) and a declared maximum (`--max-memory`) per application. The stack sits first in linear memory, so an overflow traps instead of corrupting data. The host validates and executes custom page sizes in both translation modes, and `build:applications` passes `--enable-custom-page-sizes` to the pinned `wasm-opt`. Third-party guests opt in with the same linker arguments, documented in `executables/wasm/README.md`.

## Impact on the design priorities

- RAM: measured initial linear memory drops by 24 to 68 percent per guest (for example Synth 131,072 B to 41,328 B); the total across the seven guests of that date drops from 983,040 B to 452,848 B. Device RAM was not profiled.
- Flash memory: no change to the module size; Binaryen keeps the custom memory type with the flag.
- CPU time: no change.
- Security and stability: the stack-first layout turns overflow into a trap; peak stack use measured in host tests is at most 11.3 KiB for the bundled guests and 16 to 20 KiB for the calculator's deepest nesting, so 32 KiB keeps about a 1.6x margin on the worst case.
- Maintainability: one build script sets the flags for all guests, tests and release packages.

## Alternatives that were rejected

- Keeping 64 KiB pages: rejected; it rounds every small guest up to a full page.
- A smaller stack (16 KiB or 8 KiB): rejected; the calculator's deepest nested expression traps at 16 KiB.
- Raising the stack per guest beyond 32 KiB: not proposed; a guest with a deeper call chain can raise `-zstack-size` itself.

## Consequences

Validators must enable custom page sizes too (`wasm-tools validate --features=...,custom-page-sizes`). A runtime without the proposal rejects these modules; the README documents the `--page-size=65536` opt-out. Wasmi 2.0.2 fixes a one-byte-page off-by-one (pull request #195).

## References

- https://github.com/xila-project/applications/pull/192
- `tools/wasm_guest_build`
- `executables/wasm/README.md` section "Guest linear memory"
- `executables/wasm/src/host/engine.rs`
