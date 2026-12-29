# 0037. Choose the WebAssembly guest stack size per application

- Status: Accepted
- Date: 2026-12-08
- Source: Recorded (https://github.com/xila-project/applications/issues/399)
- Crates: `xila-wasm-guest-build`, `xila-wasm`, `xila-calculator`, `xila-clock`, `xila-dashboard`, `xila-digits`, `xila-home-assistant`, `xila-pixel-painter`, `xila-shortcuts`, `xila-synth`, `xila-text-editor`, `xila-weather`
- Review trigger: a guest reaches a peak stack depth above 12 KiB, or a guest needs a larger stack than 16 KiB

## Context

Record 0013 (2026-11-24, [applications#192](https://github.com/xila-project/applications/pull/192)) linked every bundled WebAssembly guest with 1-byte linear memory pages and a shared 32 KiB stack (`-zstack-size=32768`), reducing initial linear memory across the seven guests of that date from 983,040 B to 452,848 B (24 to 68 percent per guest; Synth 131,072 B to 41,328 B). The stack sits first in linear memory, so every running guest reserves 32 KiB of linear memory for it.

Only Calculator needs that much stack. Its parser allows 32 levels of nesting, which uses between 16 and 20 KiB of stack. Every other bundled guest with host tests stayed at or below 11.3 KiB. On boards without PSRAM, the per-guest linear memory limit is 96 KiB (Platforms #250), so 16 KiB of unused stack takes one sixth of a guest's memory budget.

## Decision

Supersede the common 32 KiB stack rule of record 0013 while keeping 1-byte linear memory pages and per-application maximums.

`tools/wasm_guest_build` accepts both the maximum linear memory and the stack size in bytes from each application's `build.rs`. It asserts at build time that the stack size is a nonzero multiple of 16 and smaller than the maximum linear memory.

Each bundled guest sets its stack size in `build.rs`:

- `xila-calculator` keeps 32 KiB (32,768 bytes) because its parser nesting limit needs 16 to 20 KiB, tested in `executables/wasm/tests/calculator.rs`.
- The nine other bundled guests (`xila-clock`, `xila-dashboard`, `xila-digits`, `xila-home-assistant`, `xila-pixel-painter`, `xila-shortcuts`, `xila-synth`, `xila-text-editor`, `xila-weather`) use 16 KiB (16,384 bytes).

Third-party guests default to `-zstack-size=16384` in `executables/wasm/README.md` and raise it when a deeper call chain requires more.

## Impact on the design priorities

Measured on 2026-12-08 with `mise run build:applications` (`release-wasm` profile and `wasm-opt -Oz`):

- RAM: each of the nine other bundled guests drops its initial linear memory by 16,384 bytes, saving 147,456 bytes (144 KiB) across the ten guests (from 647,104 bytes to 499,648 bytes total). Calculator stays at 48,864 bytes.
- Flash memory: no change to module sizes.
- CPU time: no change.
- Security and stability: the stack still sits first in linear memory, so an overflow traps instead of corrupting static data. Host tests exercise the eight guests that have headless test suites at the new stack sizes. Static call-graph inspection of the two guests without headless Wasm tests (`xila-digits` and `xila-weather`) shows direct-call stack depths under 8 KiB and 4 KiB respectively.
- Maintainability: `tools/wasm_guest_build` enforces the alignment and memory bounds for every guest in one place.

## Alternatives that were rejected

- **Measure each guest's exact peak and set a tight custom stack per application**: saves a few extra kilobytes per guest, but requires re-measuring whenever a guest changes.
- **Keep 32 KiB for all guests**: wastes 16 KiB of linear memory in every running guest other than Calculator.

## Consequences

Any guest whose call chain grows beyond 12 KiB must raise its stack size argument in `build.rs` to preserve a safety margin and add a host test covering that path. Adding a new guest requires choosing both its maximum linear memory and its stack size in `build.rs`.

## References

- [applications#399](https://github.com/xila-project/applications/issues/399)
- 0013. Link guests with byte-sized memory pages and a 32 KiB stack (superseded by 0037; see the index)
- `tools/wasm_guest_build/src/lib.rs`
- `executables/wasm/README.md` section "Guest linear memory"
