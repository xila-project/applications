# 0044. Write the WASI host once for every WebAssembly engine

- Status: Accepted
- Date: 2026-12-12
- Source: Recorded ([Applications issue 470](https://github.com/xila-project/applications/issues/470))
- Crates: xila-wasm
- Amends: [0042](0042-select-webassembly-engines-at-registration.md)
- Review trigger: an engine that cannot stop a guest after an import returns, or a measurement that shows the Wasmi build larger than before this record.

## Decision

Write each WASI Preview 1 function once, generic over a small trait,
`WasiCaller`. The trait gives the per-process WASI state, the executable
context, the stop check and the guest memory. It does not name an engine.

A WASI function returns an `Outcome`: a WASI status, or an interrupt. An
interrupt is `Suspend` for a call that must wait, `Exit` for `proc_exit`
and `Trap` for a fault that stops the guest. A pending call is a value:
a yield, a clock poll or a started path operation. The function gives it to
`WasiCaller::suspend`, which keeps it until the engine suspends the guest.
The shared async function `complete` waits for it and writes its outputs to
guest memory.

The interrupt holds no pending call, so an `Outcome` fits in registers. A
larger `Outcome` goes through memory at each WASI import. On the
classic WT32-SC01 firmware, this choice saves about 1 KiB of flash.

Each engine has a thin adapter. The Wasmi adapter implements `WasiCaller`
over `wasmi::Caller`. It stores a pending call in the store and suspends the
resumable call. On resume, it runs `complete` and passes the status back to
the guest.

A pending call keeps no guest memory pointer. `complete` takes the guest
memory again after the wait, because the memory can grow and move while
the guest is stopped.

## Reasons

- One copy of the WASI logic. The previous functions took a
  `wasmi::Caller`, so a second engine would need a second copy of 46
  functions.
- A pending call as a value lets each engine choose how it stops and
  resumes the guest.
- Static dispatch through a generic trait adds no allocation and no
  virtual call. The Wasmi build keeps one copy of each function.

## Impact on the design priorities

- RAM: no change in static RAM (`.data` and `.bss`). A pending call holds
  the same data as before.
- Flash memory: 136 bytes less on the classic WT32-SC01 firmware with
  Wasmi (2,839,231 bytes instead of 2,839,367). The WAMR firmware does not
  contain the WASI functions yet: 24 bytes more. Measured with linked
  firmware, see [Applications issue 470](https://github.com/xila-project/applications/issues/470).
- CPU time: one extra match on the outcome of each WASI call. The Wasmi
  adapter looks up the memory export each time a function takes the guest
  memory, as before.
- Maintainability: the WASI functions no longer depend on an engine.

## Rejected alternatives

- A copy of the WASI functions for each engine: two copies to keep equal.
- A trait object for the caller: a virtual call for each memory access,
  and no gain in code size, because Wasmi is the only user in most builds.
- WAMR's own libc-wasi: it gives the guest direct host file system
  access, outside the Xila VFS confinement and rights.
