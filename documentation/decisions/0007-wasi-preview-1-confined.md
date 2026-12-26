# 0007. Provide all WASI Preview 1 imports, confined to preopened directories

- Status: Accepted
- Date: 2026-11-12
- Source: Recorded (https://github.com/xila-project/applications/pull/87, https://github.com/xila-project/applications/pull/92, https://github.com/xila-project/applications/pull/165)
- Crates: xila-wasm
- Review trigger: Wasmi gains component-model support (upstream wasmi#897), or a guest needs preopened sockets

## Context

Guests are untrusted code. A Wasm guest could reach files outside its preopened directories through symbolic links. Links already inside a preopen were followed from the real root. Links the guest created with absolute targets were accepted by the host check but resolved from the real root later.

## Decision

The host provides all 46 `wasi_snapshot_preview1` functions plus the Xila-specific `fd_control`. So any guest that links against the Preview 1 libc loads. Before pull request #92, a guest whose C library merely referenced a missing import failed to load under Wasmi. Every path operation resolves beneath its preopened directory through Core's confined `*_beneath` virtual file system operations. `..`, absolute link targets and chained links that leave the preopen return `ENOTCAPABLE`. A guest cannot create a link with an absolute target or with a `..` component in its target. It also cannot rename such a link, or make a hard link to it, when another program created it. A target with `..` can stay inside at first and leave after a rename of the link or of a directory above it. Core still confines the guest, but other programs follow the link with their own access. A directory the guest opens keeps its original preopen as its confinement root. So replacing it with a link later cannot widen access. Preopens are resolved once at startup. And `path_open` looks up the final component atomically. So a rename between check and open cannot change the outcome. Descriptors carry rights that only shrink.

Each descriptor stores its base and inheriting rights alongside its handle.
This keeps the rights with the handle when a guest renumbers it and removes the
separate map for rights reductions. Each mask occupies four bytes.
`path_open` drops bits outside the Preview 1 snapshot. It rejects requests
that exceed the parent's inheriting rights before opening the path and drops
file-only base rights on directories. The root preopen and standard streams
retain their full launch rights while the launch policy is under review.

Vectored I/O copies the bounded vector table to the stack before transferring
data. Buffers can overlap the table or each other. The host processes buffers
in table order and writes the result count last. The snapshot keeps the
validated offsets and lengths stable if a read overwrites the guest table.
See [applications#318](https://github.com/xila-project/applications/issues/318).

Directory enumeration uses backend positions as cookies. A request at the
current position continues without a seek. A seek to another position can
walk backend metadata, for example when a guest retries a partial LittleFS
record. The host keeps only the current record in memory.
See [applications#330](https://github.com/xila-project/applications/issues/330).

The Xila `fd_control` import uses the command direction to require read or
write rights. It requires both rights if the command has both direction flags
or has no direction flag. The virtual file system still checks the open mode
for write commands.

## Impact on the design priorities

- RAM: one stored root path per opened directory. File reads and writes stay allocation-free. `fd_read`/`fd_write` copy directly between guest memory and the file.
- Flash memory: host code grew by 3.3 percent on x86_64 release for the 21 added imports. It was measured in pull request #92.
- CPU time: one extra root path clone per path operation, the cost recorded in pull request #87. Not measured on hardware.
- Security and stability: confinement fails closed with `ENOTCAPABLE`. The host test runs a real guest through link escapes, forged links and retargeted preopens.
- Maintainability: the host ABI keeps a single `memory` export and the Preview 1 surface, which the bundled Rust and C toolchains emit.

## Alternatives that were rejected

- WASI Preview 2 components: not adopted. Wasmi has no near-term component-model support upstream (issue #28). All bundled guests are Preview 1 modules.
- Rejecting only `..` in the path text: rejected because the virtual file system then followed links from the real root.

## Consequences

Guests get a POSIX-like file interface without access outside their preopen. A guest can still rename a directory that contains such a link of another program, because the rename does not search the directory. An archive with links such as `../lib/x` does not unpack completely in a guest. Sockets stay unopened (`sock_*` returns errors) until a runner parameter preopens them. WASI-NN is not provided. The neural-network loader is used through the native device interface instead.

## References

- [applications#87](https://github.com/xila-project/applications/pull/87)
- [applications#92](https://github.com/xila-project/applications/pull/92)
- [applications#165](https://github.com/xila-project/applications/pull/165)
- [applications#28](https://github.com/xila-project/applications/issues/28)
- [core#815](https://github.com/xila-project/core/pull/815)
- [core#836](https://github.com/xila-project/core/issues/836)
- `executables/wasm/README.md`
- `executables/wasm/src/host/wasi/`
