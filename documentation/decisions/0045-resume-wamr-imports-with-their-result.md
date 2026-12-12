# 0045. Resume a waiting WAMR import with its result

- Status: Accepted
- Date: 2026-12-12
- Source: Recorded ([Applications issue 470](https://github.com/xila-project/applications/issues/470))
- Crates: xila-wasm
- Amends: [0044](0044-engine-neutral-wasi-host.md)
- Review trigger: an upstream WAMR interface that completes a native import after a suspension, or a guest ABI that repeats waiting WASI calls.

## Decision

The WAMR adapter of the WASI host stops the guest after a waiting import
returns. The import returns a placeholder result. The engine completes the
pending operation, then writes its status in place of the import result and
resumes the guest. The SDK fork provides this as
`Instance::resume_with_result`.

The classic interpreter keeps the import result on top of the operand stack
of the suspended frame. The fast interpreter keeps it in the slot that the
call instruction names. The SDK writes the 32-bit status there.

The adapter registers the WASI functions with the native symbol registration
of the SDK. The `define_wasi_module!` macro generates the import table of
each WASI source module. WAMR's own WASI library stays off.

## Reasons

- WASI guests built with wasi-libc do not repeat a call. The retry status of
  the graphics bridge does not work for them.
- The guest sees a waiting call as one call, as on Wasmi.
- The status is written after the wait, so no guest memory pointer is kept
  across the suspension. The memory can grow and move during the wait.
- WAMR's WASI library opens host files directly, outside the Xila virtual
  file system, its confinement and its rights.

## Impact on the design priorities

- RAM: the guest state holds the WASI state, as on Wasmi. `Runtime::new` of
  the SDK builds one signature string for each import in heap memory, for
  each guest. See [Applications issue 470](https://github.com/xila-project/applications/issues/470)
  for the measurements.
- Flash memory: the WAMR firmware contains the WASI functions. See
  [Applications issue 470](https://github.com/xila-project/applications/issues/470).
- CPU time: one extra interpreter suspension for each waiting call.
- Security and stability: the helper writes into the suspended frame. It is
  `unsafe`: only a WASI import that returns an `i32` may suspend the call.

## Rejected alternatives

- A retry status, as in the graphics bridge: wasi-libc does not repeat
  calls.
- A wait inside the import: WAMR calls an import as a plain function, which
  cannot wait.
- WAMR's WASI library: no Xila confinement, rights or virtual file system.
