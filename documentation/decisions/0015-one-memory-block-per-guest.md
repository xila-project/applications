# 0015. Reserve one linear memory block per guest

- Status: Accepted
- Date: 2026-11-28
- Source: Recorded (https://github.com/xila-project/applications/pull/231, https://github.com/xila-project/applications/issues/193)
- Crates: xila-wasm, xila-wasm-guest-build
- Review trigger: a board without PSRAM appears, or a measured guest peak exceeds its declared maximum on hardware

## Context

Wasmi allocates guest linear memory with its own allocator semantics. On boards with external pseudo-static RAM (PSRAM), a large allocation should land there. The host should know the exact worst-case size of a guest before it starts. Growth past the declared maximum must fail instead of corrupting another allocation.

## Decision

The runner reserves one Wasmi static linear memory block per guest. If the module declares a maximum (record 0013 declares one for every bundled guest), the block has that size. Otherwise the block holds the initial memory plus a growth allowance (64 KiB by default, configurable with `WasmExecutable::with_limits`). [Record 0026](0026-bound-webassembly-source-and-linear-memory.md) adds an upper limit to either reservation. After validating the original module, the host moves the defined memory into a host import in the source buffer. So Wasmi uses the fixed block with the same memory index, exports and data segments. The block comes from the platform allocator, which prefers PSRAM for large allocations when the board registers it. `memory.grow` returns -1 beyond the block. It keeps existing data at the same address. The runner releases the block when the guest exits.

## Impact on the design priorities

- RAM: one contiguous block per guest with a known worst case. The bundled guests range from 64 KiB for Calculator and Synth to 256 KiB for Home Assistant. Measured host peak is 547,901 B without growth. It is 547,917 B when a guest grew from 64 KiB to its 512 KiB maximum.
- Flash memory: no change.
- CPU time: no added copy. Growth keeps data in place.
- Security and stability: a fixed block makes out-of-memory a clean `-1` instead of an allocation failure inside Wasmi. The tests cover both translation modes, byte and standard pages, growth to the limit and failure after the limit.
- Maintainability: one reservation path for all guests. The allowance is a runner parameter for Platforms.

## Alternatives that were rejected

- Letting Wasmi grow memory with its own allocation: rejected. The host could not bound the guest or place the block in PSRAM deliberately.
- A per-guest fixed pool: rejected. One block per running guest from the platform allocator uses memory only while the guest runs.
- Non-contiguous (segmented) linear memory: not pursued (issue #193). It needs a Wasmi fork, slows every access and breaks the host's direct byte-slice access. Multi-memory does not help Rust or C guests. Remapping through the ESP32 MMU has no spare address window on the classic ESP32.

## Consequences

Every bundled guest declares a maximum. Common toolchains omit it by default, so the runner accepts guests without a maximum ([applications#193](https://github.com/xila-project/applications/issues/193)). The application template tracks adding a maximum in wasm_application_template#12. Board-specific allowances and hardware measurements are tracked in [platforms#250](https://github.com/xila-project/platforms/issues/250).

## References

- [applications#231](https://github.com/xila-project/applications/pull/231)
- [applications#193](https://github.com/xila-project/applications/issues/193)
- `executables/wasm/README.md` section "Guest linear memory"
- `executables/wasm/src/host/main.rs`
