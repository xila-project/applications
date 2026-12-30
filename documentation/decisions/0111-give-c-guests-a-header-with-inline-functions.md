# 0111. Give C guests a header with inline functions

- Status: Accepted
- Date: 2026-12-30
- Source: Recorded ([Applications issue 804](https://github.com/xila-project/applications/issues/804))
- Crates: xila-wasm
- Review trigger: the first release, a second import that C guests need, or a Zig version whose `translate-c` keeps the import module.

## Context

A guest in C had no supported way to open a window. The Cargo feature `c_bindings` generated a header in the build directory of Cargo, and the C functions were Rust functions. A C user had to install Rust and write a crate that produces a static library. No test linked or ran a C guest.

## Decision

The header `executables/wasm/include/xila/graphics.h` is in the repository. It is the only file that a C guest needs. It has the types, the constants, the import `xila_v1.graphics_call` and one `static inline` function for each call.

The test `c_headers` generates the header from the registry of the locked Core revision. The same registry generates the call table of the host. The test fails when the file differs. Core makes the header of the native SDK in the same way, and the two headers have the same names and types.

The feature `c_bindings` and the Rust functions for C are removed.

`examples/window` has one program in C, C++ and Zig. Zig builds the three in continuous integration, because its archive of 57 MB contains Clang and the C library. The archive of the WASI SDK has 192 MB.

## Impact on the design priorities

- RAM and flash memory: none. The firmware contains no part of this change.
- Size of a guest with a window and a counter: 948 bytes in C, 985 bytes in C++ and 2,068 bytes in Zig. `snprintf` adds 19.6 KB to a C guest with Zig and 17.5 KB with Clang, so the example converts the number itself.
- CPU time: none in the host. A guest build no longer runs `cbindgen`.
- Security and stability: the host checks each call as before.
- Maintainability: less generator code, and one more generated file to write after an update of Core that changes the calls.

## Alternatives that were rejected

- A static library in each release. The release process has one more file for each version, and the user must link it.
- A document about the Rust crate that makes the library. A C user must then install Rust.
- No C functions. The native SDK already offers them, and other languages than Rust use the C header.
- The header only as a build output. A user must then run Cargo to get it.

## Consequences

- An update of Core that adds or changes a graphics call also changes the header. The test gives the command that writes it.
- `translate-c` of Zig drops the import module of the header. A Zig program defines the function `xila_graphics_import`, which calls the import. The example shows it.

## References

- `executables/wasm/tests/c_headers.rs`
- `examples/window/`
- [Decision 0091](0091-give-guests-one-versioned-import-module.md)
