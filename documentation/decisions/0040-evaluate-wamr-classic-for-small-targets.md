# 0040. Evaluate WAMR classic for small targets

- Status: Superseded by [0043](0043-run-guests-with-wamr-classic-by-default.md)
- Date: 2026-12-09
- Source: Recorded ([Applications issue 403](https://github.com/xila-project/applications/issues/403))
- Crate: xila-wasm
- Amends: [0001](0001-run-guests-with-wasmi.md)
- Review trigger: a production Calculator launch comparison on the classic WT32-SC01, or an upstream release that includes the required WAMR and SDK APIs

## Context

Record 0001 adopted Wasmi after the original WAMR port needed a long-lived fork.
Xila targets devices with as little as 256 KB of RAM. Keep the memory
requirements of the current guest host while evaluating another interpreter.

The December 2026 comparison in Espressif QEMU used the same standard-page
Calculator guest, four stub imports and a fixed board configuration. It
measured the following sizes in bytes. See issue 403 for the exact setup and
the definition of each column.

| Interpreter | Flash | Static RAM | Peak heap from load to exit |
| --- | ---: | ---: | ---: |
| Wasmi 2.0.2 | 941,636 | 29,356 | 314,228 |
| WAMR classic | 230,120 | 16,968 | 183,432 |
| WAMR fast | 235,556 | 18,000 | 317,212 |

WAMR classic saved 711,516 flash bytes and 130,796 bytes of peak heap in
this harness. Both WAMR interpreters resumed after an instruction budget stop.
In a separate warmed test, WAMR classic used 14 to 20 percent fewer cycles for
memory and function calls, 44 percent more for arithmetic, and 5.76 times the
Calculator cycles of Wasmi lazy. WAMR fast used 29 to 38 percent fewer cycles
than Wasmi lazy across the four workloads. These are QEMU harness measurements
with stub imports and engine-managed linear memory. See issue 403.

On 9 December 2026, separate builds used the classic WT32-SC01 board crate
and the production host imports. Both images used Platforms `6358c56` with the same board features and
Application sources. Only the WebAssembly host profile differed. Flash is the
size of the firmware application image. Static RAM is the sum of the ELF data
and zero-initialized data sections, as in the Platforms size report.

| Production host | Flash (bytes) | Static RAM (bytes) |
| --- | ---: | ---: |
| Wasmi | 2,871,408 | 135,212 |
| WAMR classic | 2,102,800 | 120,696 |

The prototype saved 768,608 flash bytes and 14,516 static RAM bytes in
this configuration.

### Fixed linear memory in the Calculator harness

Measured on 9 December 2026 in Espressif QEMU 9.2.2 (build 20261109),
using the ESP32 revision 3 fixture, 4 MiB of emulated PSRAM and
`-icount shift=7,sleep=off`. The harness uses the Calculator source at
`798c32d`, queues `2 + 3 =` and closes the window after checking that the
result is `5`. It supplies stub imports. Each successful row gave the same
heap readings in three boots.

All sizes are in bytes. Load peak covers source allocation through
instantiation. Execution peak covers guest entry through return, starting
with the resident heap at instantiation. WAMR classic at `bf1ac498` reserves
the declared maximum at instantiation and keeps the address stable. Wasmi
2.0.2 uses lazy translation and imports a fixed backing allocation with the
same maximum. Both engines validate the module. The tight-maximum row changes
only the archived byte-page guest's declared maximum. The tight-initial row
relinks with `--initial-memory=38072 --max-memory=38072` so that linker-defined
heap bounds also reflect the new initial size.

| Memory layout | Initial | Reserved | Final | WAMR load peak | WAMR execution peak | Wasmi load peak | Wasmi execution peak |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 64 KiB pages | 65,536 | 65,536 | 65,536 | 183,440 | 183,440 | 193,548 | 314,280 |
| 1-byte pages, tight maximum | 37,344 | 38,072 | 38,072 | 155,680 | 155,680 | 192,956 | 286,348 |
| 1-byte pages, tight initial and maximum | 38,072 | 38,072 | 38,072 | 155,940 | 155,940 | 193,476 | 286,792 |

With the tight maximum, WAMR used 27,760 fewer bytes at peak execution than
with standard pages. Its peak was 130,668 bytes below Wasmi with the same
memory limits. The tighter initial size removed growth during this workload
without reducing the fixed reservation. The relinked guest was 260 bytes larger
than the archived byte-page guest and WAMR retained that source during execution.

### WT32-SC01 Calculator launch

Measured on 9 December 2026 in Espressif QEMU 9.2.2 (build 20261109),
with the classic WT32-SC01 firmware, 4 MiB of emulated PSRAM and
`-icount shift=7,sleep=off`. The probe replaces the physical display with a
480 × 320 screen device. It uses the board's production graphics imports
and launches Calculator from the LittleFS seed with the board limits.
The measurements used byte-page Calculator guests built for the
prototype graphics interface of each engine. The probe asks the window to
close after it appears. Both guests exit with status 0.

The heap counter covers all firmware allocations in SRAM and PSRAM.
Peak covers launch through exit and exceeds the earlier boot peak for
both engines. Figures are in bytes.

| Host | Before launch | Window ready | Peak through exit | Peak above prelaunch use |
| --- | ---: | ---: | ---: | ---: |
| Wasmi | 62,136 | 357,288 | 357,792 | 295,656 |
| WAMR classic | 61,144 | 264,896 | 265,440 | 204,296 |

In QEMU, the WAMR probe used 92,352 fewer bytes of total heap at peak.
The firmware configurations have a 196,608-byte SRAM heap budget.
Calculator needs PSRAM with either engine.

### Physical WT32-SC01 smoke test

On 9 December 2026, the maintainer ran the prototype install image on a
physical classic WT32-SC01 with ESP32 revision 1.0 and 4 MiB of PSRAM.
The image used Applications `a6357a82`, SDK `26745765`, WAMR `bf1ac498`
and Platforms `6358c56`. The board booted and passed the PSRAM self-tests.
The maintainer created an account over serial. Calculator launched
successfully under WAMR classic, rendered on the screen and responded to
touch input. The peak heap and CPU cycle figures in this record come from
the QEMU runs.

## Proposal

Keep Wasmi as the default during the prototype. The opt-in WAMR classic
host runs Calculator. It reserves one linear memory block up to the board
and guest limit ([0015](0015-one-memory-block-per-guest.md)). Instructions
run in resumable slices. The guest graphics interface retries a pending
import after the runner has waited for an event or stop signal. The runner
holds no graphics lock or guest memory borrow while it waits. Both engines
provide the same graphics import. A Calculator package built with this
interface is engine-neutral. Rebuild graphics guests that use the previous
import.

### Engine by target

| Target | Proposed engine | Conditions |
| --- | --- | --- |
| Microcontrollers | WAMR classic on boards that pass the parity and hardware checks. Keep Wasmi available as a Cargo fallback. | The classic WT32-SC01 firmware build used less flash and static RAM with WAMR. QEMU with emulated PSRAM and a screen device measured lower peak heap with WAMR. Calculator needs PSRAM with either engine. The prototype passed a Calculator launch and touch test on a physical classic WT32-SC01 with 4 MiB of PSRAM. WAMR classic used 5.76 times the Calculator cycles of Wasmi lazy in the separate warmed harness. Several applications can run at the same time. Each launch owns its SDK runtime and instance, and the runtimes share one interpreter. A Linux test runs two guests together. Memory use with two guests is not measured on a board. Verify memory and execution budgets on each board. |
| Browser, with Xila itself built for `wasm32` | Wasmi through the Cargo host feature. | The existing Rust build works in the browser. A WAMR browser host requires a separate C port. |
| Desktop | Wasmi by default. Keep WAMR opt-in on compatible native targets for comparison. | The measured savings come from ESP32 builds. Desktop keeps the existing host until desktop measurements and parity checks support a change. |

Write host functions once against an engine-neutral interface for checked
guest memory, per-instance state and requests to wait or stop. Keep import
registration, calling conventions, resumption and trap translation in the
engine adapters. The prototype shares some host logic and still has separate
graphics and WASI bindings. Complete the shared interface before selecting a
different default engine on any board.

### WAMR build for a browser host

A future port needs a C toolchain that targets the same `wasm32` environment
as the Rust host. It also needs a platform layer for allocation, time and
diagnostics, with software bounds checks and no dependency on native threads
or virtual memory mapping. The pinned WAMR source has no `wasm32`
`invokeNative` assembly. A port must use raw native callbacks or validate
the generic C path selected by `WAMR_BUILD_INVOKE_NATIVE_GENERAL` against
WebAssembly's indirect-call type checks. This prototype covers the native
host only. [WAMR native-call build options](https://github.com/wasm-micro-runtime/wasm-micro-runtime/blob/main/doc/build_wamr.md#invoke-general-ffi)

The typed SDK registers its callbacks with
`wasm_runtime_register_natives_raw`. WAMR calls a fixed-signature wrapper
with the execution environment and argument slots. The wrapper recovers
the typed instance data and exposes checked access to guest memory. These
imports bypass the architecture-specific `invokeNative` call path.
[Typed SDK registration](https://github.com/AlixANNERAUD/wamr-rust-sdk/blob/53186976b016837418b35ff616302e9d9342beb4/src/interpreter.rs)

Pin the WAMR and Rust SDK forks to reviewed commits until upstream releases
resumable metering, byte pages, the fixed linear-memory allocator contract,
the allocator-backed interpreter profile and the typed callback interface.
Move to upstream releases when those releases cover the prototype
requirements and pass the same checks.

## Impact

- RAM: the classic interpreter retains the module source and uses a separate
  interpreter stack. One fixed allocation bounds guest linear memory and
  prevents growth copies. Host waits reuse the existing executor stack.
- Flash memory: the full classic WT32-SC01 firmware with WAMR classic used
  768,608 fewer flash bytes than with Wasmi (see Findings). Engine-neutral
  packages cost guest code size with either engine: the shared retry loop made
  the Calculator guest 793 bytes larger (94,081 to 94,874 bytes, without
  `wasm-opt`).
- CPU time: an idle window can wait for an event. WAMR classic used 5.76 times
  the Calculator cycles of Wasmi lazy in the warmed QEMU harness. Measure
  Calculator latency with production imports and budgets.
- Security and stability: WAMR checks the binary before it runs. The runner
  limits memory and tables and refuses unsliced automatic initializers. Typed
  callbacks keep instance data and linear memory at the lifetime of the call.
- Maintainability: the C build adds a toolchain, a platform layer and an
  allocator boundary. Typed callbacks keep raw instance pointers inside the
  SDK and make checked memory access reusable.

## Review

Measure flash, static RAM, peak heap and Calculator launch latency on the
current classic WT32-SC01 firmware for both engines. Check event waits and
cancellation, including while the graphics lock is busy. Check interpreter
stack use for the deepest Calculator expressions
([issue 424](https://github.com/xila-project/applications/issues/424)).
Check heap placement and the largest free contiguous block. Before making
WAMR the default, verify the rest of the guest and WASI interfaces and
supported host targets.
