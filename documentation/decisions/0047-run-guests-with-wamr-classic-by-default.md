# 0047. Run WebAssembly guests with the WAMR classic interpreter by default

- Status: Accepted
- Date: 2026-12-12
- Source: Recorded (https://github.com/xila-project/applications/issues/403, maintainer decision of 2026-12-12)
- Crates: xila-wasm
- Supersedes: [0001](0001-run-guests-with-wasmi.md)
- Amends: [0040](0040-evaluate-wamr-classic-for-small-targets.md), [0044](0044-engine-neutral-wasi-host.md), [0046](0046-resume-wamr-imports-with-their-result.md)
- Review trigger: a smaller engine (tinywasm, measured in issue 403) gives the same RAM and flash memory use with faster execution, or a guest needs a Wasm proposal that the WAMR classic interpreter does not support

## Context

Record 0001 adopted Wasmi without a measured size, RAM or execution-time comparison. Issue 403 measured both engines on 8 and 9 December 2026, in Espressif QEMU and on a physical classic WT32-SC01, with the production host and the classic board crate (record 0040 holds the harness numbers).

In Espressif QEMU on 8 December 2026, with the same standard-page Calculator guest, WAMR classic used 711,516 fewer flash bytes and 130,796 fewer bytes of peak heap than Wasmi. On 9 December 2026, the full classic WT32-SC01 firmware with the production host imports measured 2,102,800 flash bytes and 120,696 bytes of static RAM with WAMR classic against 2,871,408 and 135,212 with Wasmi: 768,608 fewer flash bytes and 14,516 fewer static RAM bytes.

On the physical classic WT32-SC01 on 9 December 2026, Calculator's first frame appeared 2.6 times sooner under WAMR classic (1.09 s against 2.79 s) and the peak heap while running was 123,016 bytes lower (268,056 against 391,072 bytes). The interface benchmark frame time was about equal for both engines (43.8 against 42.6 million cycles per frame), because graphics work, not the interpreter, sets the frame rate. WAMR classic computed CoreMark 1.9 times slower and warm Calculator evaluations 2.2 times slower than Wasmi, but 100,000 graphics host calls took 1,947 million cycles against 6,054 for Wasmi.

## Decision

The `wasm` executable runs guests with the WAMR classic interpreter by default on every host target that can build it: the Xtensa microcontrollers (ESP32, ESP32-S3) and the desktop Linux hosts. The Platforms board crates enable `wasm-engine-wamr` by default. Wasmi stays available as the optional `engine_wasmi` Cargo feature. The browser host keeps Wasmi, because the WAMR C code cannot build for the `wasm32` browser target. The WAMR fast interpreter stays opt-in through `engine_wamr_fast_interpreter` on boards with PSRAM.

The engine is selected at registration (record 0042): the host passes `WamrEngine::DEFAULT` or `WasmiEngine::DEFAULT` to `WasmExecutable::new`. One engine compiles per build.

**WASI dependency resolved by [issue 470](https://github.com/xila-project/applications/issues/470).** Before 2026-12-12 the WAMR host provided only three WASI Preview 1 functions (`clock_time_get`, `fd_write` for standard output and error, `proc_exit`) against 46 on Wasmi, so guests that use files, paths, descriptors, environment, arguments or poll ran on Wasmi only. Issue 470 merged as pull requests #479 (record [0044](0044-engine-neutral-wasi-host.md), one engine-neutral WASI host) and #480 (record [0046](0046-resume-wamr-imports-with-their-result.md), the WAMR adapter resumes a waiting import with its result), with the SDK pinned to tag `xila-integration-2026-12-12-import-result`. The WAMR host now provides all 46 WASI Preview 1 functions, so every guest runs on either engine.

## Impact on the design priorities

- RAM: WAMR classic used 130,796 fewer bytes of peak heap in QEMU and 123,016 fewer bytes on the classic WT32-SC01, and 14,516 fewer bytes of static RAM in the full firmware. RAM is the first design priority, so this decides the choice.
- Flash memory: 711,516 fewer flash bytes in the QEMU harness and 768,608 fewer bytes in the full classic WT32-SC01 firmware. Flash is the second priority.
- CPU time: WAMR classic computes 1.9 to 2.2 times slower on arithmetic workloads, but host calls cost much less and graphical frame times are about equal. The slower computation is the accepted cost of the smaller RAM and flash use.
- Security and stability: WAMR validates every module before execution. The host keeps the same bounds on guest memory, tables and time slices (records 0008, 0029), and the metering branch provides resumable instruction-limit stops.
- Maintainability: the C engine adds a toolchain and a platform layer to the firmware build. The typed SDK keeps the raw instance pointers inside the SDK, and the engine trait of record 0042 keeps the host code engine-neutral.

## Alternatives that were rejected

- Wasmi as the default: rejected on the measurements above. It stays as the `engine_wasmi` feature for hosts that cannot build the C engine and for comparisons.
- WAMR fast interpreter as the default: fastest on computation and host calls, but it has the highest peak heap and the slowest load of the three engines. It stays opt-in for boards with PSRAM.
- A Rust rewrite of WAMR: rejected in issue 403. The linked WAMR code is about 96 KB; a Rust interpreter is unlikely to be smaller or faster, and Wasmi with `wasmparser` is about 768 KB.

## Consequences

Boards whose chip cannot build the WAMR interpreter profile (the RISC-V ESP32-C6 and ESP32-P4) keep Wasmi. The browser host keeps Wasmi. Switching an engine changes fuel and cycle costs, so each board's launch limits and slice calibration are reviewed per board. Revisit this record with the tinywasm measurement of issue 403, or when a guest needs a proposal that WAMR classic lacks.

## References

- [Issue 403](https://github.com/xila-project/applications/issues/403) (measurements of 8 and 9 December 2026)
- [Record 0001](0001-run-guests-with-wasmi.md) (superseded)
- [Record 0040](0040-evaluate-wamr-classic-for-small-targets.md) (the evaluated proposal)
- [Record 0042](0042-select-webassembly-engines-at-registration.md) (engine selection at registration)
- `executables/wasm/Cargo.toml` (`engine_wamr`, `engine_wasmi`, `engine_wamr_fast_interpreter`)
- `executables/wasm/README.md`
