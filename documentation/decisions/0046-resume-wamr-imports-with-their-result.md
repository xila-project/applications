# 0046. Resume a waiting WAMR import with its result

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

The SDK writes the status only when an import with one `i32` result asked
for the suspension, and the call has not resumed since. It refuses the write
after a suspension by the instruction budget, after an import without a
result, and when the interpreter has no suspended frame: in these cases the
slot holds a guest value. An import that asks for a suspension as the last
action of the call, such as a tail call from the entry function, ends the
call. The engine then reports an error, because the operation and its
result are lost.

The adapter registers the WASI functions with the native symbol registration
of the SDK. The `define_wasi_module!` macro generates the import table of
each WASI source module, with the native signature of each import built at
compile time. WAMR's own WASI library stays off.

WAMR runs the start function of a module during the instantiation, and that
call cannot stop. A WASI call that must wait in a start function traps with
a message that names the cause.

## Reasons

- WASI guests built with wasi-libc do not repeat a call. The retry status of
  the graphics bridge does not work for them.
- The guest sees a waiting call as one call, as on Wasmi.
- The status is written after the wait, so no guest memory pointer is kept
  across the suspension. The memory can grow and move during the wait.
- WAMR's WASI library opens host files directly, outside the Xila virtual
  file system, its confinement and its rights.

## Impact on the design priorities

- RAM: the guest state holds the WASI state, as on Wasmi. The import
  signatures stay in read-only data, so a guest keeps no copy of them
  ([Applications issue 481](https://github.com/xila-project/applications/issues/481)).
  Loading a module still builds the native symbol arrays of the imports for
  the time of the load, 16 bytes for each import on a 32-bit target.
- Flash memory: the WAMR firmware contains the WASI functions. See
  [Applications issue 470](https://github.com/xila-project/applications/issues/470).
- CPU time: one extra interpreter suspension for each waiting call.
- Security and stability: the helper writes into the suspended frame. The
  SDK checks that the suspension came from an import with an `i32` result,
  so the write cannot change a guest value.

## Rejected alternatives

- A retry status, as in the graphics bridge: wasi-libc does not repeat
  calls.
- A wait inside the import: WAMR calls an import as a plain function, which
  cannot wait.
- WAMR's WASI library: no Xila confinement, rights or virtual file system.
