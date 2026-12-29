# 0047. Run WebAssembly guests with the WAMR classic interpreter by default

- Status: Accepted
- Date: 2026-12-12
- Source: Recorded (https://github.com/xila-project/applications/issues/403, maintainer decision of 2026-12-12)
- Crates: xila-wasm
- Supersedes: 0001
- Amends: 0040, [0044](0044-engine-neutral-wasi-host.md), [0046](0046-resume-wamr-imports-with-their-result.md)
- Review trigger: a smaller engine (tinywasm, measured in issue 403) gives the same RAM and flash memory use with faster execution, a guest needs a Wasm proposal that the WAMR classic interpreter does not support, or the pinned WAMR SDK builds for riscv32 (the RISC-V boards could then switch)

## Context

Record 0001 adopted Wasmi without a measured size, RAM or execution-time comparison. Issue 403 measured both engines on 8 and 9 December 2026, in Espressif QEMU and on a physical classic WT32-SC01, with the production host and the classic board crate (record 0040 holds the harness numbers).

In Espressif QEMU on 8 December 2026, with the same standard-page Calculator guest, WAMR classic used 711,516 fewer flash bytes and 130,796 fewer bytes of peak heap than Wasmi. On 9 December 2026, the full classic WT32-SC01 firmware with the production host imports measured 2,102,800 flash bytes and 120,696 bytes of static RAM with WAMR classic against 2,871,408 and 135,212 with Wasmi: 768,608 fewer flash bytes and 14,516 fewer static RAM bytes. On 12 December 2026, with the relocked dependencies of platforms#447, the same firmware measured 2,128,992 application-image bytes with WAMR classic against 2,824,784 with Wasmi 2.0.6, and 106,396 bytes of static RAM against 108,224: 695,792 fewer flash bytes and 1,828 fewer static RAM bytes (platforms#443).

On the physical classic WT32-SC01 on 9 December 2026, Calculator's first frame appeared 2.6 times sooner under WAMR classic (1.09 s against 2.79 s) and the peak heap while running was 123,016 bytes lower (268,056 against 391,072 bytes). The interface benchmark frame time was about equal for both engines (43.8 against 42.6 million cycles per frame), because graphics work, not the interpreter, sets the frame rate. WAMR classic computed CoreMark 1.9 times slower and warm Calculator evaluations 2.2 times slower than Wasmi, but 100,000 graphics host calls took 1,947 million cycles against 6,054 for Wasmi.

## Decision

The `wasm` executable runs guests with the WAMR classic interpreter by default on the Xtensa microcontrollers (ESP32, ESP32-S3): the Platforms board crates enable `wasm-engine-wamr` by default. The desktop Linux native example is the exception: it keeps Wasmi, because this crate's own `default` feature set selects `engine_wasmi` and the example's tests (`tests/wasm_task_metrics.rs`) drive the Wasmi engine API (`wasmi::Engine`, `Linker`, `Module`, `Store`, `GlobalStore`, `WasiContext`) directly, so they do not compile against `engine_wamr`; `wasm-engine-wamr` stays opt-in there (platforms#443). Wasmi stays available everywhere as the optional `engine_wasmi` Cargo feature. The browser host keeps Wasmi, because the WAMR C code cannot build for the `wasm32` browser target. The WAMR fast interpreter stays opt-in through `engine_wamr_fast_interpreter` on boards with PSRAM.

The engine is selected at registration (record 0042): the host passes `WamrEngine::DEFAULT` or `WasmiEngine::DEFAULT` to `WasmExecutable::new`. One engine compiles per build.

**WASI dependency resolved by [issue 470](https://github.com/xila-project/applications/issues/470).** Before 2026-12-12 the WAMR host provided only three WASI Preview 1 functions (`clock_time_get`, `fd_write` for standard output and error, `proc_exit`) against 46 on Wasmi, so guests that use files, paths, descriptors, environment, arguments or poll ran on Wasmi only. Issue 470 merged as pull requests #479 (record [0044](0044-engine-neutral-wasi-host.md), one engine-neutral WASI host) and #480 (record [0046](0046-resume-wamr-imports-with-their-result.md), the WAMR adapter resumes a waiting import with its result), with the SDK pinned to tag `xila-integration-2026-12-12-import-result`. The WAMR host now provides all 46 WASI Preview 1 functions, so every guest runs on either engine.

## Impact on the design priorities

- RAM: WAMR classic used 130,796 fewer bytes of peak heap in QEMU and 123,016 fewer bytes on the classic WT32-SC01, and 14,516 fewer bytes of static RAM in the full firmware on 9 December 2026 (1,828 fewer on 12 December 2026, platforms#443). RAM is the first design priority, so this decides the choice.
- Flash memory: 711,516 fewer flash bytes in the QEMU harness and 695,792 fewer bytes in the full classic WT32-SC01 firmware of 12 December 2026 (platforms#443). Flash is the second priority.
- CPU time: WAMR classic computes 1.9 to 2.2 times slower on arithmetic workloads, but host calls cost much less and graphical frame times are about equal. The slower computation is the accepted cost of the smaller RAM and flash use.
- Security and stability: WAMR validates every module before execution. The host keeps the same bounds on guest memory, tables and time slices (records 0008, 0029), and the metering branch provides resumable instruction-limit stops.
- Maintainability: the C engine adds a toolchain and a platform layer to the firmware build. The typed SDK keeps the raw instance pointers inside the SDK, and the engine trait of record 0042 keeps the host code engine-neutral.

## Alternatives that were rejected

- Wasmi as the default: rejected on the measurements above. It stays as the `engine_wasmi` feature for hosts that cannot build the C engine and for comparisons.
- WAMR fast interpreter as the default: fastest on computation and host calls, but it has the highest peak heap and the slowest load of the three engines. It stays opt-in for boards with PSRAM.
- A Rust rewrite of WAMR: rejected in issue 403. The linked WAMR code is about 96 KB; a Rust interpreter is unlikely to be smaller or faster, and Wasmi 2.0.6 with `wasmparser` links about 755 KB (768 KB with 2.0.2; the 2.0.6 upgrade of applications#482 shaves 12,816 bytes on the WT32-SC01).

## Consequences

The RISC-V boards (ESP32-C6, ESP32-P4) keep Wasmi: the pinned WAMR SDK build profile panics on their riscv32 bare-metal targets (`wamr-sys` build.rs rejects `riscv32imac-unknown-none-elf` and `riscv32imafc-unknown-none-elf`), which is a limit of the SDK build profile, not of the chips; revisit when the SDK builds for riscv32. The browser host keeps Wasmi. The `host.xila_task_metrics` import is served by the Wasmi host only: the WAMR host registers just `host.xila_graphics_call_retry` and `host.hello` (applications#496). Switching an engine changes fuel and cycle costs, so each board's launch limits and slice calibration are reviewed per board: the classic WT32-SC01 review is done (issue 403, 2026-12-09, physical board) and the ESP32-S3 QEMU board passed its smoke test on 2026-12-12, while the WT32-SC01 Plus has only image-size measurements so far (platforms#443) and no board review yet. Revisit this record with the tinywasm measurement of issue 403, when a guest needs a proposal that WAMR classic lacks, or when the pinned SDK builds for riscv32.

## References

- [Issue 403](https://github.com/xila-project/applications/issues/403) (measurements of 8 and 9 December 2026)
- [Platforms PR 443](https://github.com/xila-project/platforms/pull/443) (the board-side switch and the 12 December 2026 firmware measurements)
- Earlier records (superseded; see the index): 0001 (adopted Wasmi on 2026-10-12; `applications#26` on 2026-10-21 rejected swapping engines solely for epoch interruption) and 0040 (2026-12-08/09 QEMU harness: Wasmi 2.0.2 941,636 B flash / 29,356 B static RAM / 314,228 B peak heap, WAMR classic 230,120 / 16,968 / 183,432, WAMR fast 235,556 / 18,000 / 317,212; 2026-12-09 WT32-SC01 prototype: Wasmi 2,871,408 B flash / 135,212 B static RAM, WAMR classic 2,102,800 / 120,696).
- [Issue 496](https://github.com/xila-project/applications/issues/496) (`host.xila_task_metrics` on WAMR)
- 0001. Run WebAssembly guests with Wasmi (superseded by 0047; see the index)
- 0040. Evaluate WAMR classic for small targets (superseded by 0047; see the index)
- [Record 0042](0042-select-webassembly-engines-at-registration.md) (engine selection at registration)
- `executables/wasm/Cargo.toml` (`engine_wamr`, `engine_wasmi`, `engine_wamr_fast_interpreter`)
- `executables/wasm/README.md`
