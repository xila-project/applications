# Linked hexdump

Enable the `native-linked` feature of `xila-hexdump`. Mount
`hexdump::HexdumpExecutable` at `/applications/executables/hexdump` with the
firmware's executable mount helper. The crate uses the linked runner without
the native ELF loader. The program receives read and write access to the
user's home directory. The POSIX layer uses that directory
(`XilaStartup.home`) as its root and resolves absolute paths relative to it.
One instance can run at a time because the POSIX library uses shared state.
Keep `--gc-sections` in the firmware link flags.

Build the SDK from the same Core revision that the firmware uses. In the Core
checkout, set `XILA_SDK_TARGET` and run `mise run sdk:build`. Use
`xtensa-esp32s3-elf` for Rust's `xtensa-esp32s3-none-elf`. For the other
supported targets, use the Rust target name.

Set `XILA_SDK_DIRECTORY` to the absolute path of the built SDK directory before
building the firmware. Keep the SDK compiler and linker tools on `PATH`.
The crate uses Python 3 and Core's SDK build tool to compile the packaged
`hexdump.c` and link it with the SDK libraries. The archive exports only the
program's entry symbol.

The Applications lockfile uses an older Core revision. To build with
`native-linked`, use a firmware workspace that selects a Core revision with
SDK `link-example` support.

Declare Core with `branch = "main"`, the same Cargo source as Applications.
Record the selected commit in the consumer's lockfile. Declaring Core with
`rev` creates a separate Cargo source and causes a
`links = "xila_abi_application"` conflict.

## Design decisions

- [0005. Release each Wasm application separately with release-plz and a signed bundle](../../documentation/decisions/0005-per-application-releases.md)
- [0013. Link guests with byte-sized memory pages and a 32 KiB stack](../../documentation/decisions/0013-byte-pages-and-32kib-stack.md)
- [0014. Shrink release guests with a size profile and wasm-opt](../../documentation/decisions/0014-size-profile-and-wasm-opt.md)
- [0018. Apache-2.0 licence with the crate manifest as single source](../../documentation/decisions/0018-apache-2-0-licence-with-manifest-single-source.md)

## Stack size

The embedded `STACK_SIZE` in `src/lib.rs` is the measured peak stack use of the
linked program plus a margin; the comment next to the constant records the
measurements. Measure a board with Core's `linked-stack-high-water-mark`
feature and debug logging enabled. Platforms' ESP32-S3 QEMU emulator smoke test
does this: it runs a worst-case hexdump battery and fails when a logged
high-water mark crosses `STACK_SIZE`.

## Design decisions

- [0020. Size the linked hexdump stack from measurements](../../documentation/decisions/0020-size-the-linked-hexdump-stack-from-measurements.md)
