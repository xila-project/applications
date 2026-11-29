# 0010. Release the WebAssembly source bytes after compilation

- Status: Accepted
- Date: 2026-11-22
- Source: Recorded (https://github.com/xila-project/applications/pull/157)
- Crates: xila-wasm
- Review trigger: Wasmi ships a streaming module constructor

## Context

The runner read the whole `.wasm` binary into a `Vec<u8>`. It kept that buffer alive for the entire guest execution. It also kept the `wasmi::Module` and `Linker` alive. On a 256 KB device, the source buffer doubles the peak launch memory of a guest.

## Decision

`load_module` reads the file and builds the `wasmi::Module`. It drops the source `Vec<u8>` before the store, linker and guest linear memory are allocated. The linker and module drop right after `instantiate_and_start` extracts the `_start` entry point, before the execution future awaits. Guest execution, exit status, cancellation and error behavior stay unchanged.

## Impact on the design priorities

- RAM: measured with a tracking allocator on real guests. Live heap while running drops by 86.4 percent for a 256 KiB custom-section guest (619,813 B to 84,466 B). It drops by 55.8 percent for a 128 KiB data-segment guest. Peak launch heap drops 12.8 to 27.1 percent.
- Flash memory: no change.
- CPU time: no added work. Buffers drop earlier.
- Security and stability: behavior is unchanged. The load path still hashes the bytes while reading them. So install-time integrity (issue #30) keeps the verified-bytes guarantee.
- Maintainability: one helper owns loading and compilation.

## Alternatives that were rejected

- Streaming module construction from the file: not possible. Wasmi 2.0 has no streaming constructor (pull request #173, item 17). A hand-written section parser would sit in front of unverified bytes.

## Consequences

The peak launch memory of a guest is now bounded by the compiled module, not by source plus module. The test `tests/source_buffer_lifetime.rs` keeps the measurement.

## References

- [applications#157](https://github.com/xila-project/applications/pull/157)
- `executables/wasm/src/host/main.rs` (`load_module`)
- `executables/wasm/tests/source_buffer_lifetime.rs`
