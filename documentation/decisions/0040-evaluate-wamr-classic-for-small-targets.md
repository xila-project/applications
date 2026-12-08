# 0040. Evaluate WAMR classic for small targets

- Status: Proposed
- Date: 2026-12-08
- Source: Recorded ([Applications issue 403](https://github.com/xila-project/applications/issues/403))
- Crate: xila-wasm
- Supersedes on acceptance: [0001](0001-run-guests-with-wasmi.md)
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

A separate build used the classic WT32-SC01 board crate and the production host
imports. Both images used Platforms `6358c56` with the same board features and
Application sources. Only the WebAssembly host profile differed. Flash is the
size of the firmware application image. Static RAM is the sum of the ELF data
and zero-initialized data sections, as in the Platforms size report.

| Production host | Flash (bytes) | Static RAM (bytes) |
| --- | ---: | ---: |
| Wasmi | 2,871,408 | 135,212 |
| WAMR classic | 2,102,128 | 120,696 |

The prototype saved 769,280 flash bytes and 14,516 static RAM bytes in
this configuration. Peak heap at production Calculator launch requires a
separate run.

## Proposal

Keep Wasmi as the default. Build an opt-in WAMR classic host for Calculator.
It reserves one linear memory block up to the board and guest limit
([0015](0015-one-memory-block-per-guest.md)). Instructions run in resumable
slices. The guest graphics interface retries a pending import after the runner
has waited for the event or stop signal. The runner holds no graphics lock
or guest memory borrow while it waits.

Pin the WAMR and Rust SDK forks to reviewed commits until upstream releases
resumable metering, byte pages, the allocator-backed interpreter profile and
the typed callback interface. Move to upstream releases when those releases
cover the prototype requirements and pass the same checks.

## Impact

- RAM: the classic interpreter retains the module source and uses a separate
  interpreter stack. One fixed allocation bounds guest linear memory and
  prevents growth copies. Host waits reuse the existing executor stack.
- Flash memory: the pilot comparison recorded a saving. The full firmware
  comparison must include the C platform, the Rust SDK and the actual imports.
- CPU time: an idle window can wait for an event. The speed results give a
  reason to measure Calculator latency with production imports and budgets.
- Security and stability: WAMR checks the binary before it runs. The runner
  limits memory and tables and refuses unsliced automatic initializers. Typed
  callbacks keep instance data and linear memory at the lifetime of the call.
- Maintainability: the C build adds a toolchain, a platform layer and an
  allocator boundary. Typed callbacks keep raw instance pointers inside the
  SDK and make checked memory access reusable.

## Review

Measure flash, static RAM, peak heap and Calculator launch latency on the
current classic WT32-SC01 firmware for both engines. Check event waits and
cancellation, including while the graphics lock is busy. Check heap placement
and the largest free contiguous block. Before making WAMR the default, verify
the rest of the guest and WASI interfaces and supported host targets.
