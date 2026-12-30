# Wasm runtime

`wasm` is the WebAssembly runtime and includes the guest graphics wrappers.
Xila runs guests with the WAMR classic interpreter by default (decision 0047);
Wasmi stays available through the `engine_wasmi` Cargo feature. Xila's shared
`EventCode` enum defines guest event values independently of LVGL. The host
translates native event variants into that contract. Graphics call IDs and
state/style definitions still follow the bundled LVGL API, so changes to those
interfaces may require rebuilding the host and guest applications together.

The Wasmi engine runs with default features disabled for `no_std` hosts. The
runtime and the translation test harness enable validation and automatic
dispatch, which falls back to portable dispatch when required by the target or
optimization level. Wasmi's memory64 support is only built for the
`memory_64` configuration (`memory_64 = ["wasmi?/memory64"]`); the
translation test harness enables it for both widths because it exercises both.

## Guests and `sudo`

Guests are untrusted code, so they never run with an identity granted by the
Shell's `sudo`. `sudo` launches its command with `Launch::with_identity`, and
Core marks that task and every task it starts as running with a granted
identity (`task::Manager::is_identity_granted`). The mark is set with the
identity and nothing clears it, whatever the environment holds and even once
the command has exited and its descendants have been reparented. The runtime
refuses to start a guest, with exit status 1, in a marked task. This covers the
mounted runner given to `sudo` directly (`sudo wasm GUEST`) and any native
program run by `sudo` that starts the runner. Core separately refuses to launch
a registered file format with another identity.

## WebAssembly features

`src/host/engine.rs` writes the validated feature set out explicitly, so a
Wasmi upgrade cannot change what guests may use. `rustc` (1.82+) and
`clang` (`--target=wasm32-wasip1`, default CPU) both emit exactly bulk memory,
multi-value, mutable globals, non-trapping float-to-int, reference types and
sign extension for this target; the guests of this repository add no
`target-feature` flags.

| Proposal | State | Reason |
|---|---|---|
| Mutable globals, sign extension, non-trapping float-to-int, multi-value, bulk memory, reference types | enabled | Default output of the Rust and C toolchains |
| Tail calls, extended constants | enabled | No cost; opt-in for guest toolchains (`+tail-call`, `-mcpu=lime1`) |
| memory64 | `memory_64` builds only | The host ABI has one address width; other builds reject memory64 modules at validation |
| Multi-memory | disabled | The host ABI and pointer translation address the single exported `memory` |
| SIMD, relaxed SIMD | disabled (not built) | No guest needs it; enabling Wasmi's `simd` feature grows the host by about 420 KiB (+29 %) |
| Custom page sizes | enabled | Bundled guests use 1-byte pages to reduce initial linear memory |
| Wide arithmetic | disabled | No bundled guest uses it |
| Threads and atomics | unsupported by Wasmi | |

Disabling Wasmi's memory64 support in `memory_32` builds saves about 2 KiB.

## Guest builds

`mise run build:applications` builds the released guests. CI and the signed
bundles use this task. It differs from a plain `cargo build` in these points:

- It rebuilds `std` and `panic_abort` for size (`-Zbuild-std=std,panic_abort`,
  `-Zbuild-std-features=optimize_for_size`).
- It compiles with `-Cpanic=immediate-abort`.
- It runs `wasm-opt` on each module.

The first two options are unstable. The task sets `RUSTC_BOOTSTRAP=1` for its
build command so that the pinned Rust 1.100.0 accepts them. The toolchain needs
the `rust-src` component, which `rust-toolchain.toml` lists. The task also
replaces `RUSTFLAGS`. The output is
`target/wasm32-wasip1/release-wasm/<application>.wasm`.

A released guest that panics traps without a message and without a location.
This also applies to a failed `unwrap`, `expect` or `assert!`. The runner
writes the trap (`UnreachableCodeReached`) to standard error and exits with
status 1.

The host can refuse a graphics call, for example with status 6 when it has not
enough memory. Do not `unwrap` such a result. Return it to `main`, write it to
standard error and exit with status 1, as the bundled guests do.

To get the panic message, build the guest with a plain Cargo command, then run
it with `--developer-mode`:

```sh
cargo build --locked -p xila-calculator --target wasm32-wasip1 --profile release-wasm
```

This command writes the same output file, so run the task again before you
package a guest. Third-party guests can use the task's options with their own
build. See [record 0036](../../documentation/decisions/0036-standard-library-for-size-and-immediate-abort.md).

## Guest linear memory

The runner reserves one linear memory block per guest. Its size is the module's
declared maximum, or the initial memory plus a growth allowance if the module
has no maximum. The board can lower this size with its linear memory limit.
The runner refuses a module whose initial memory exceeds that limit.
The runner reserves and grows memory in whole guest pages. If a request
exceeds the block, `memory.grow` returns `-1`. Growth keeps existing data at the same address.
The runner releases the block when the guest exits.

Platforms set these limits with `LaunchOptions::with_limits`. Pass the first
three values in bytes and the last in elements per table. Set the options on
the runner with `WasmExecutable::new(engine).with_options(options)`.
The defaults are 4 MiB for the module file, 16 MiB for linear memory, 64 KiB
for the growth allowance, and 65,536 elements per table. An initial table
above the limit prevents instantiation. `table.grow` returns `-1` when the
table would exceed the limit. The runner checks the file size before it
reserves a source buffer. Failure to allocate the source buffer or linear memory block ends the launch with an error.
Each launch has its own limits. Interpreter allocations and total heap use
across guests need a separate admission policy.

The shared guest build script, `tools/wasm_guest_build`, sets 1-byte linear
memory pages (`--page-size=1`), a stack size (`-zstack-size`), and a
maximum (`--max-memory`) for each bundled application. The initial memory
holds the stack and the static data without rounding up to a multiple of
64 KiB. Each application's `build.rs` selects both its maximum linear memory
and its stack size in bytes.

The stack is placed first in memory, so an overflow stops the guest with an
out-of-bounds memory access trap instead of corrupting its data. The deepest
call chain of the bundled guests is the calculator's: an expression nested to
the parser's limit of 32 levels needs between 16 and 20 KiB of stack, and a
host test evaluates one, so Calculator keeps a 32 KiB stack (`32768`). The
eight other guests with host tests used at most 11.3 KiB (the synthesizer, then
10.3 KiB for the text editor). Digits and Weather have no host tests; static
inspection gives a maximum call depth of 7,984 and 3,184 bytes. Each of these
guests sets a 16 KiB stack (`16384`). A guest with a deeper call chain can set a
larger `-zstack-size`.

A default Rust build for `wasm32-wasip1` has more than 1 MiB of initial linear
memory, so a board with little RAM refuses it. For example, the generic ESP32
and ESP32-S3 images without PSRAM accept 96 KiB. Third-party guests opt in the
same way. For Rust 1.100.0 targeting `wasm32-wasip1`, pass these linker
arguments, for example from a build script with `cargo:rustc-link-arg-bins`, or
with `-C link-arg=...` in the Cargo target configuration:

```text
--page-size=1
-zstack-size=16384
--max-memory=65536
```

Adjust the example maximum for the guest's stack, static data and peak heap
use. The full maximum must fit in a contiguous block on the target.

The proposal allows only 1-byte and 65,536-byte pages. Run Binaryen with
`--enable-custom-page-sizes` when optimizing these modules, as
`mise run build:applications` does. WebAssembly's `memory.size` and
`memory.grow` count in the module's page size, and the bundled WASI libc
allocator follows the linked page size. Custom allocators and direct callers of
the memory intrinsics must use the same unit. A runtime that does not implement
the proposal rejects such a module; link with `--page-size=65536` for it.
Validators must enable the proposal too, for example
`wasm-tools validate --features=wasm2,custom-page-sizes` or Wasmparser's
`WasmFeatures::CUSTOM_PAGE_SIZES`.

## Task metrics

The host import `xila_v1.task_metrics` gives every guest system executor
totals. Both engines serve it with the same sampler
(`src/host/metrics_call/sampling.rs`). An engine adapter stops the guest,
and completes the sample before the guest resumes.
A trusted launcher can grant a guest access to per-task activity.
Rust guests call `wasm::task_metrics::read` with the `guest` feature and
compute loads with `executor_loads`, `total_load` and `task_shares`.

```rust,ignore
fn read(executors: &mut [ExecutorRecord], tasks: &mut [TaskRecord])
    -> Result<SnapshotHeader, Error>;
```

The import has the signature
`(record_version, header, executors, executor_capacity, tasks, task_capacity) -> status`.
The record version is an `i32`: the layout that the guest reads. The other five
parameters have the guest pointer width. Capacities count records.
The little-endian records have no padding. The current record version is 1.

| Record | Size | Fields in order |
|---|---|---|
| `SnapshotHeader` | 24 bytes | timestamp (u64), executor count (u32), task count (u32), record version (u64) |
| `ExecutorRecord` | 32 bytes | executor, busy, idle, timestamp (u64 each) |
| `TaskRecord` | 32 bytes | busy (u64), identifier (u32), reserved zero (u32), generation (u64), executor (u64) |

| Status | Meaning |
|---|---|
| 0 | Sample written |
| 2 | An output range is invalid or overlaps another nonempty range |
| 3 | Metrics are unavailable |
| 4 | A rate limit, contention or a full heap prevented the sample. Retry later. |
| 5 | The host does not write the record version that the guest asks for |

The host validates the full output ranges before sampling. Empty record
buffers are valid. Every output byte stays unchanged on any nonzero status,
including `Busy`. On success each record buffer receives the smallest of its
capacity, the header count and the host limit (4 executors or 32 tasks).
Without a per-task grant, the task count is zero and the task buffer stays
unchanged. A granted guest also sees zero if there are no registered tasks.

Match task records by identifier and generation. This pair identifies one
Core task registration. Tasks appear in identifier order. Executor identifiers
are opaque and stay stable while the same executor address and start time
appear in consecutive host samples. If the executor stops appearing, a
later sample can assign it a new identifier. A task whose executor has no
record in the host sample has `NO_EXECUTOR`.

The minimum interval is one second per guest by default. A board can set
`LaunchOptions::task_metrics_interval_milliseconds` in its native launcher. The board also
permits at most one sampling attempt every 50 ms across all guests. The host
uses a monotonic clock for both limits. The limits and the executor identifiers
are in fixed storage. Each sample allocates its record buffers on the heap: one
for the executors, and one for the tasks of a granted guest. The host frees
them before the guest resumes. A failed allocation gives status 4.

Trusted native code can set `LaunchOptions::allow_per_task_metrics` when it
sets the runner options with `with_options`. The default runner leaves the grant off. Runner
and guest arguments, the guest environment and the module cannot grant access.

Enable `xila-wasm/task_metrics` in the host build to include the sampler and
enable Core task metrics. Without this feature, the import returns status 3
without reading guest memory.

## MQTT client

The feature `mqtt` of the guest API adds `wasm::mqtt`. A `Client` is one session
of the device `/devices/network/mqtt_client`. It needs no host import, and a
host build does not contain it.

```rust,ignore
let mut client = Client::connect(&Connect::new("broker.local"))?;
while !matches!(client.wait_event()?, Event::Connected { .. }) {}
client.publish("room/temperature", b"21.5", Quality::AtMostOnce, false)?;
client.finish()?;
```

The device holds one command and one event. While the event has no reader, the
session takes no commands, so a guest with one task that only waited for room
would wait for ever. A command waits for room while no event arrives. When an
event arrives first, the command fails with `ErrorKind::WouldBlock` and has no
effect. Read the event, which is ready, then send the command again.

| Call | Waits |
|---|---|
| A command | Until the device has room or an event arrives. It polls 100 times each second. |
| `poll_event` | No |
| `wait_event` | Until an event arrives. The host suspends the guest. |
| `wait_event_for` | Until an event arrives or the limit passes. It polls 20 times each second. |

A command that `Client::send` takes with an identifier has a result: the event
`Completed` with this identifier, when the broker accepted the command. A session
that ends has no more results. Send the commands without a result again in the
next session.

A guest without a window can run as a service. It must read its events, so that
the session can send its keep-alive packets.

## TCP client

The feature `tcp` of the guest API adds `wasm::tcp`. A `Client` is one connection
of the device `/devices/network/tcp_client`. It needs no host import, and a host
build does not contain it.

```rust,ignore
let limit = Duration::from_secs(2);
let mut client = Client::connect("192.168.1.50", 502, limit)?;
client.set_deadline(Instant::now() + limit);
client.write_all(b"question")?;
client.read_exact(&mut answer)?;
```

`Client` implements `Read` and `Write` of the standard library. Each call waits
until the deadline and then fails with `ErrorKind::TimedOut`, so a silent server
cannot block a guest with one task. Set a new deadline before each exchange.
While the client connects, the host suspends the guest. While it reads or
writes, the guest asks the device 100 times each second.

The connection has no Transport Layer Security. Only the owner and the group of
the device can open it. A guest of another user gets
`ErrorKind::PermissionDenied`. A WebAssembly service can open the device only if
a service of its package has the network right `connect`.

## Imports

A guest can import two modules. `wasi_snapshot_preview1` holds the functions
of WASI Preview 1. `xila_v1` holds all the functions that Xila adds:

| Function | Use |
|---|---|
| `graphics_call` | One call of the [graphics interface](GRAPHICS_ABI.md). Only with the `graphics` feature |
| `task_metrics` | [Task metrics](#task-metrics) |
| `fd_control` | [Device control commands](#device-control-commands) |

A change that existing guests cannot use gets a new module name.
[Record 0091](../../documentation/decisions/0091-give-guests-one-versioned-import-module.md)
states the rules. Both engines give an import that waits its result: a guest
calls each function one time.

## Modules that a runner accepts

Both engines check each module in the same way (`src/host/admission.rs`), so a
module that starts on a computer also starts on a board. The runner refuses:

- a start function, and an export named `__wasm_call_ctors` or
  `__post_instantiate`;
- a table without a maximum, or with a maximum above the table limit;
- a table with an initializer expression;
- more than one linear memory, a shared memory, and a page size other than 1
  byte and 64 KiB;
- a memory when no whole page fits the memory limit and the growth allowance,
  unless its declared maximum is zero;
- a 64-bit memory, except on Wasmi in a `memory_64` build.

The engines still differ in the WebAssembly proposals that they run.
[Record 0092](../../documentation/decisions/0092-check-a-module-in-the-same-way-on-each-engine.md)
states the reasons.

## WASI Preview 1

All 46 `wasi_snapshot_preview1` functions are provided, so any guest that links against the Preview 1 libc loads. Every
path operation resolves beneath its preopened directory using Core's
`*_beneath` VFS operations: `..` and absolute symlink targets are
`ENOTCAPABLE`, and a directory opened by a guest keeps its preopen as its
confinement root.

The WASI functions do not depend on an engine. Each function is generic over
the `WasiCaller` trait (`src/host/wasi/caller.rs`) and returns a WASI status
or an interrupt. A call that must wait gives a pending value to the adapter:
a yield, a clock poll, a started path operation or the buffer of `random_get`.
The completion of `random_get` opens `/devices/random/source` and fills the
buffer. A read of the device can give fewer bytes than asked. The other tasks
run after each 256 bytes, and a stop request ends the call there.

The engine adapter stops the guest and waits for the value with `complete`.
When the guest resumes, the adapter gives it the status. The adapters are
`src/host/wasi/wasmi_adapter.rs` and `src/host/wasi/wamr_adapter.rs`. The
conformance tests (`src/host/wasi/conformance.rs`) run on both engines.

| Import | Behavior |
|---|---|
| `fd_read`, `fd_write`, `fd_control` | Wait for the device when it is not ready. A descriptor with `NONBLOCK` returns `EAGAIN`. A transfer that waited moves at most 256 bytes |
| `fd_pread`, `fd_pwrite` | Read or write at an offset without using or moving the cursor; guest buffers are used directly (no allocation) and validated before any byte moves; a failure after progress reports the partial count. Standard streams are `ESPIPE`, directories `EISDIR`, wrong access mode `EBADF` |
| `fd_tell` | Current cursor. `FD_SEEK` implies `FD_TELL`. Standard streams return `ESPIPE`. |
| `fd_readdir` | Resumes from the backend position in the cookie. Writes the prefix of a record if the full record does not fit. The host keeps the entry of a partial record for the retry with the same cookie. Another cookie can require a backend seek. |
| `fd_sync`, `fd_datasync` | Flush the file (a directory has nothing to flush) |
| `fd_advise` | Validates the advice (`EINVAL` outside 0-5) and succeeds: there is no page cache |
| `fd_allocate` | Like `posix_fallocate`: grows to `offset + len`, never shrinks, `len == 0` is `EINVAL`, overflow `EFBIG`, read-only `EBADF` |
| `fd_filestat_get`, `path_filestat_get` | `ctim` reports the last status change time (`Statistics::status`), not the creation time. `dev` is the identifier of the mount, from 1 to 255, or 0 for an entry on no mount such as a pipe. Two mounts can use the same inode, so `(dev, ino)` identifies a file |
| `fd_filestat_set_size` | Truncates or zero-extends a writable file |
| `fd_filestat_set_times`, `path_filestat_set_times` | `ATIM`/`MTIM`/`*_NOW` with the Preview 1 invalid combinations as `EINVAL`; `lookupflags` `SYMLINK_FOLLOW`; Xila stores whole seconds, so nanoseconds are truncated; `*_NOW` uses the realtime clock |
| `fd_fdstat_set_flags` | Replaces the status flags: append and nonblocking are honored, `DSYNC`/`RSYNC`/`SYNC` are `ENOTSUP`, unknown bits `EINVAL` |
| `fd_fdstat_set_rights` | See Rights below |
| `fd_renumber` | Atomically moves `fd` onto `to` and closes the old `to`. Both must be open (`EBADF`): the environment offers no `dup2`. Rights, the preopen name and the confinement root move with the descriptor |
| `path_rename` | `rename_beneath` across two directory descriptors; renaming the base directory is `EBUSY`; a directory beneath itself is `EINVAL`; across mounts `EXDEV`; a link with an absolute target or a `..` component is `ENOTCAPABLE` |
| `path_remove_directory` | Only empty directories (`ENOTEMPTY`, `ENOTDIR` for files and links, `EINVAL` for `.`) |
| `path_link` | Hard links: LittleFS and the memory file system do not have them, so after confinement and existence checks a valid request is `ENOTSUP` (a directory source is `EPERM`, an existing target `EEXIST`, other mounts `EXDEV`). The host file system of the native runner has them. Without `SYMLINK_FOLLOW`, a source link with an absolute target or a `..` component is `ENOTCAPABLE` |
| `proc_raise` | Default dispositions, since Preview 1 cannot install handlers: `chld`, `cont`, `urg`, `winch` return; `stop`/`tstp`/`ttin`/`ttou` are `ENOTSUP` (no job control); every other signal ends the guest like `proc_exit(128 + signal)`; numbers outside 1-30 are `EINVAL` |
| `sock_accept`, `sock_recv`, `sock_send`, `sock_shutdown` | Preview 1 only operates on pre-opened sockets and Xila pre-opens none: `EBADF` for a closed descriptor, `ENOTSOCK` for any open one. Wiring a socket variant to Core's network subsystem is future work |

### Rights

The host gives the standard streams and the root preopen their existing full
rights. `path_open` ignores bits outside the Preview 1 snapshot and returns
`ENOTCAPABLE` if either requested mask exceeds the parent's inheriting rights.
It removes file-only base rights from new directories. The base mask selects
the file access mode.

A guest has at most 32 open descriptors. The standard streams and the
preopened directories are part of this number. At the limit, `path_open` returns
`EMFILE` and does not change the file system.

`path_open` rejects unknown flag bits with `EINVAL` and unsupported
synchronization flags with `ENOTSUP`. It applies append and nonblocking
to files. Directory opens accept and drop `NONBLOCK`, which wasi-libc `opendir`
(and so `std::fs::read_dir`) passes, and reject `APPEND` with `ENOTSUP`.
Truncation without creation requires an existing writable file. Exclusive
open requires creation. A directory open cannot create or truncate.

`fd_fdstat_get` reports both effective masks. `fd_fdstat_set_rights` can only
remove rights. The call ignores reserved bits in the request. Operations
that require a missing right return `ENOTCAPABLE`.
### Device control commands

`xila_v1.fd_control` sends a command to the device of a descriptor. It
requires `FD_READ` for read commands and `FD_WRITE` for write commands.
Commands with both or neither direction flag require both rights. The virtual
file system also checks the file access mode for write commands.

The host accepts only the commands of its list
(`src/host/wasi/control.rs`): audio playback, GPIO lines, the status of the
human interface emulation, neural network inference, 1-Wire search and
selection, and the connection of a TCP client. It refuses all other commands
with `ENOTSUP`, before the device gets them. A guest that needs one more
command needs a change of the list and of record 0091.

The feature `control` of the guest API adds the function `wasm::control`. It
sends a command of the Core `device` crate with its types, so a guest needs no
`unsafe` code. `wasm::control_with_retries` tries again while the device is busy.
The feature adds the Core crate `file_system` to the guest, which defines the
command contract. A guest that sends no command does not enable it. The feature
`tcp` enables it.

`--instruction-limit` supplies the fuel budget for each cooperative execution
slice. Wasmi 2 meters input Wasm operators instead of its internal bytecode, so
the same budget may yield at different intervals than with Wasmi 1. A bulk
operation can require more fuel than one normal slice; the runtime replenishes
at least the amount required to resume it.

### Translation

`--translation eager` (the default) translates every function to Wasmi's
internal code while the module loads; `--translation lazy` translates each
function at its first call, which lowers the load peak and the resident size
of guests that never call most of their code, at the cost of a pause at each
first call. Building with the `lazy_translation` feature makes lazy the
default, so a target where the peak matters most can opt in. Either way the
whole module is validated before it is instantiated.

Wasmi charges lazy translation to the running guest's fuel, with its default
costs. A slice that ends inside the translation of a callee pauses the call,
and the next slice resumes it with the fuel that the translation requires
(Wasmi 2.0.6 or later; earlier versions returned a fatal error). Wasmi cannot
pause the call of the entry function, which is translated before the guest
starts. The host starts that call again with a doubled slice until the
translation fits. A function is translated at most once, and a function body
is never larger than the module, which is read whole into memory. All lazy
pauses together never exceed the work eager translation does in one go while
loading, so a guest cannot hold the executor any longer than eager loading
already allows.

Wasmi 2 has no streaming module constructor (`Module::new_streaming` was
removed in Wasmi 1.0), so the source is still read whole and released as soon
as the module is built.

## Test Calculator

From the Applications repository root on Linux:

```sh
rustup target add --toolchain 1.100.0 wasm32-wasip1

# Headless acceptance: builds the real guest, enters 1 + 2 = through LVGL
# button events, checks the displayed result, requests close, checks cleanup.
cargo +1.100.0 test -p xila-wasm --features graphics \
  --target x86_64-unknown-linux-gnu --test calculator

# Interactive native display. Click calculator buttons; press Enter in the
# launching terminal to request close and let the test finish successfully.
cargo +1.100.0 test --manifest-path executables/calculator/Cargo.toml \
  --target x86_64-unknown-linux-gnu --test calculator_test \
  -- --ignored --nocapture
```

The interactive test requires a working native graphical session. Its terminal
close path sends Xila's window-close event, rather than abruptly killing the VM.
The guest handles that event as a numeric code, not an invalid Rust enum variant.

Other focused tests:

```sh
cargo +1.100.0 test -p xila-graphics-bindgen --target x86_64-unknown-linux-gnu
cargo +1.100.0 test -p xila-wasm --features graphics --target x86_64-unknown-linux-gnu
cargo +1.100.0 test -p xila-wasm --no-default-features \
  --features engine_wasmi,graphics,memory_64 --target x86_64-unknown-linux-gnu
```

Calculator is a wasm32 guest, so its acceptance test is not run in the memory64
configuration. Core/adapter tests cover both guest-word widths. Portable memory
tests, 90% line and function coverage commands, and Miri commands are documented in
[`tests/translation/README.md`](tests/translation/README.md).

## Graphics architecture

Pixel Painter uses the reusable indexed-canvas helpers. `indexed_canvas_create`
allocates a host-owned image; `indexed_canvas_set_pixels` validates and copies
palette indexes and RGB888 palette entries from guest memory. The per-VM image
budget is 65,536 pixels. Buffers remain alive through native object deletion and
are reclaimed afterward or at VM teardown.

`window_pop_pointer_event` extends event polling with event-time x/y coordinates
relative to the target content area and its width/height. For events without
pointer data it writes `i32::MIN` to x/y and zero to width/height. The original
`window_pop_event` contract is unchanged. Textarea copying, keyboard attachment,
padding, and flag removal also have checked adapters. New Xila helpers have
append-only IDs starting at `0xf000`, preserving existing call numbering.

Run the headless Wasm app acceptance and ABI boundary tests with:

```sh
cargo test -p xila-wasm --features graphics,xila/graphics_rendering_xrgb8888 \
  --test graphics_canvas --test pixel_painter --test tile_merge \
  --test serpent --test serpent_memory --test hardware_lab
```

- `subsystems/graphics/bindings_generator` discovers and orders one shared LVGL ABI
  catalog; unsupported calls keep their IDs. The supported-call declaration
  (`graphics_bindgen::abi`) checks full C signatures, not just argument counts,
  and generates both the guest bindings and Core's host call table. The catalog
  is compatible with guest bindings built from the same LVGL revision/configuration,
  not a stable cross-version ABI.
- Core's graphics executor (`graphics::call`, in `subsystems/graphics`) runs every
  graphics call: it owns the graphics lock, each VM's object table, the event
  queue and the extension calls. `src/host/graphics/mod.rs` is the Wasm transport
  over it: it presents the guest's linear memory as a `LinearMemory` with the
  guest's 32- or 64-bit word. It uses no Wasmi types and no global
  graphics-manager lookups; the thin `graphics/wasmi.rs` adapter alone handles
  imports, exports, memory/store borrowing, and context capability checks.
- Object handles (Core's `graphics::call::State`) are 32-bit `lvgl-rust` generational handles (16-bit slot +
  16-bit generation, 65,536 reuse generations per slot) tracked in a per-VM
  sorted `Vec<u32>` handle table. Every guest handle is verified by binary
  search in the calling VM's table before resolving it in `lvgl-rust`'s
  registry, rejecting forged, stale, or cross-VM handles with
  `GraphicsError::InvalidHandle`. There is no 15-VM cap; live VMs are
  registered dynamically in a growable host table of `Side` pointers with no
  static reservation. Guest handle typedefs (`ObjectHandle`, `LvObject`) and
  `object_delete(u32)` are widened to 32 bits while preserving all call IDs.
- One global `set_free_observer` removes freed handles from the owning VM's
  table and reclaims retained side-table entries and quota counters immediately
  when LVGL finishes object destruction (including cascading and external
  deletes), without per-object `DELETE` callbacks or `Rc` wrappers. VM teardown
  deletes the VM's still-live objects under the graphics manager lock (skipping
  already-dead children and ignoring refused structural deletions) and
  unregisters its `Side` before freeing it, including on traps. Registration
  clears matching pre-existing queued targets to null before issuing a new
  handle, so native address reuse cannot grant an old unknown event a new
  capability. Event codes are preserved.
- Text setters validate NUL termination (and UTF-8 where required) directly in
  guest memory and pass pointers to LVGL's synchronous copying setters with
  zero host allocations. Button maps (one packed allocation for pointer table
  plus strings), grid tracks, calendar highlights, line points, chart series,
  indexed canvases (one packed allocation), and alias kinds live in a sparse
  per-VM side table keyed by raw handle; plain widgets add zero host
  side-table entries. A map or grid replacement switches LVGL to the new
  buffer before releasing the old one.

Enable the optional `graphics` feature for host bindings. Select the Xila
rendering feature appropriate to the platform (e.g.
`xila/graphics_rendering_xrgb8888` for a standalone host library check). Normal
non-graphical runtime use does not enable graphics.

Guest-only consumers must disable defaults to avoid enabling the host runtime.
Set `default-features = false` on the workspace dependency before inheriting
it in guest members:

```toml
wasm = { workspace = true, default-features = false, features = ["guest", "graphics", "memory_32"] }
```

The guest build reads the LVGL headers, which need an LVGL configuration. Set
`DEP_LV_CONFIG_PATH` to the directory of your `lv_conf.h`, or enable the feature
`vendored_lvgl_configuration` to use the configuration that `lvgl-rust-sys`
ships. `DEP_LV_CONFIG_PATH` takes precedence. A guest outside this repository
that has no configuration of its own needs the feature, and no dependency on
`lvgl-rust-sys`.

### C, C++ and Zig guests

[`include/xila/graphics.h`](include/xila/graphics.h) is the complete interface of
a guest with a window. A C or C++ program needs this one file, Clang and a WASI
sysroot. It needs no Rust and no Xila library: each function is `static inline`
and calls the import `xila_v1.graphics_call`, so an unused function adds no bytes.
The names and types are those of `xila/graphics.h` in the native SDK of Core.
[`include/xila/task_metrics.h`](include/xila/task_metrics.h) has the metrics
import, its records and their layouts.

The call identifiers are frozen (Core record 0345), so a guest also runs on a
later host with the same major version of the interface. The test `c_headers`
generates the headers from the declaration that also generates the call table of the
host, and fails when a file differs. After an update of Core, write them again:

```sh
XILA_UPDATE_HEADER=1 cargo test --locked -p xila-wasm --test c_headers
```

[`examples/window`](../../examples/window) has the same small window in C, C++
and Zig. `make -C examples/window` builds the three modules with Zig 0.17.1. The
test `window_examples` runs them and clicks the button.

- C++: compile with `-fno-exceptions -fno-rtti`. The example uses no C++ library.
- Zig: `zig translate-c` converts the header, but drops the import module. The
  program defines `xila_graphics_import`, as the example does. It also exports the
  C function `__main_void`. `pub fn main() u8` adds 1.4 KB and needs the linker option
  `--max-memory=262144`, because its startup code reads the arguments and the environment.
  `pub fn main() !void` adds 49 KB.

See [record 0111](../../documentation/decisions/0111-give-c-guests-a-header-with-inline-functions.md).

Weather's guest and host-test wiring compile against this crate, but graphical
execution still requires APIs beyond the Calculator subset listed below.

### Supported calls and limits

This first milestone supports windows (creation, icon, event pop), object
creation/deletion, position/size and scalar geometry queries, alignment,
layout update, built-in default/flex/grid layout selection, flex flow/alignment/
grow, width/height, flags, validated Grid tracks/placement/alignment, local
background/text/border/radius/opacity/text-alignment/min-max styling, semantic
theme surfaces and host font roles, labels (creation/text), button matrices
(creation/map/selection), range/value/mode/orientation for Arc/Bar/Slider,
Switch orientation/state, Spinner animation parameters/duration/sweep, Dropdown
and Roller with bounded copied options, selection and selected-text queries, and
percentage conversion. Calendar supports validated today/shown dates, bounded
copied highlights, and shown-date output. Spinbox supports bounded range/value/
step/digit-format operations, rollover, increment, and decrement. Most other
widget-specific query/configuration APIs and advanced style properties remain
unsupported. Chart supports bounded series slots and copied values; Line accepts
bounded points copied into host-owned memory because LVGL retains the point
array pointer. List supports copied text sections/buttons with safe child
handles, and Tileview supports bounded tile creation and active-tile navigation.
List text is UTF-8 validated in guest memory and passed to LVGL's copying
calls without a host allocation; the guest never passes icon, tile, or series
pointers to LVGL.
The shadcn-themed slice adds Badge and Card helpers, Button variants, and Input
error states by calling the shared `lvgl_theme_shadcn` theme APIs.

- No fixed concurrent graphical VM limit (dynamic per-VM registry and sorted
  handle tables); object slots are dynamically grown in non-moving doubling
  chunks up to 65,535 live objects and reused across 65,536 generations after
  deletion.
- 64 map entries including the sentinel; 1024 bytes per NUL-terminated string.
- 8192 retained map-string bytes per widget, including the native sentinel.
- 1024 option-string bytes/64 entries per Dropdown or Roller, with an 8192-byte
  per-VM retained high-water budget shared with Calendar highlights, Line points,
  and List text. Calendar accepts at most 32 dates; Roller infinite mode has a
  512-byte input cap to bound LVGL's repeated internal option storage.
- Spinbox values are limited to ±1,000,000, step to 1..=1,000,000, and digit
  count to 1..=10. Calendar dates use Gregorian validation.
- Chart allows up to 8 series and 128 values per series; Line allows up to 128
  points. List allows 64 child items and Tileview 32 live tiles per view; tile
  coordinates must be unique within a view.
- Theme variants are 0..=4, surfaces are 0..=3, and error flags are boolean;
  palette updates remain owned by the existing display theme integration.
- Null and empty-string guest map sentinels both become LVGL's empty-string
  terminator. Row separators are preserved.

Return status zero means success. Errors are nonzero: invalid count 1, invalid
memory 2, unavailable capability 3, unsupported call 4, invalid handle 5,
resource limit 6, invalid value 7, native failure 8.

Calls requiring arbitrary native structure layouts, guest callbacks, retained
guest pointers, raw font/image/chart handles, or unsupported LVGL APIs return unsupported.
No typed host reference is formed from guest memory.

## Scheduling and remaining limitations

WASI `poll_oneoff` supports up to 64 subscriptions: realtime/startup clocks with
relative and absolute deadlines, and descriptors that the guest wants to read or
write. It validates explicit little-endian records and outputs, suspends the VM,
asynchronously waits, then reacquires memory and resumes with ready events.
Unsupported clocks return errors. A closed descriptor, or one without the
necessary right or access mode, gives an event with its error, not an error of
the call. A pipe reports the number of bytes that wait in it. For all other
descriptors this number is zero, which means that the host does not know it.
The TCP client and the MQTT client have a readiness probe: a wait for them ends
when data arrives or the connection ends. A device without a probe, such as the
terminal, is always ready, so a guest that sets `NONBLOCK` on it must still
sleep between its attempts
([record 0102](../../documentation/decisions/0102-wait-for-descriptors-in-poll-oneoff.md)).
The startup-clock implementation follows the existing Xila time manager; it is
not an independent hardware monotonic-clock source.

Fuel exhaustion and `sched_yield` yield to the executor. Clock polling uses
resumable Wasmi host calls; suspension is VM-local. WebAssembly start-section
suspension is not supported; WASI command guests should use exported `_start`.
The former `--install` option and the guest `__install` export are removed:
the host rejects `--install` and never runs an `__install` export, so installing
or discovering an application never executes guest code. Applications supply
their launcher metadata in a bundle-local `shortcuts/main.json`.

[`GRAPHICS_ABI.md`](GRAPHICS_ABI.md) describes the graphics ABI, its widget
coverage and its limits. [core#483](https://github.com/xila-project/core/issues/483)
tracks the open work.

The existing stdin fixture passes with a line of input. Running it with closed
stdin (`/dev/null`) exposes an unrelated `drivers_std::StandardInDevice` bug:
it discards the actual read count and reports the buffer length even at EOF.

Host tests and Miri do not establish embedded hardware correctness or firmware
RAM/flash costs. Native LVGL integration tests are separate from the portable
translation coverage gate; no full LVGL/WASI compatibility is claimed.

## Cooperative execution control

Host callers can retain an `Arc<ExecutionControl>` and pass a clone to
`WasmExecutable::execute`. `request_stop()` stops only that execution and cannot be
cleared. Join the execution future before replacing its module or releasing its
storage/graphics. Fuel slices, yield and clock-poll waits observe the token and
termination or interrupt signals sent to the guest's task, which is how the OS
lifecycle stops guests during a shutdown. Guests cannot request a shutdown: the
lifecycle request API is host-only. The legacy process-wide signal broadcast is
retained for native runners; it is not the per-guest control API. Host calls that
block synchronously cannot be preempted, and a timeout must retain their resources.

## Executable integrity

An executable inside `/applications/bundles/<package>/executables/` is a
**managed** package executable. Before compiling it, the runner reads the
bundle's installed `.xila/manifest.json` (written and sealed by the
installer after verifying the package). It checks the digest of the bytes
that the engine loads. The file path uses
`xila-package-verification::ContentVerifier`. The code store checks its
prepared image against the protected record for that manifest digest. The runner
refuses the executable, with a `wasm: refusing to run <path>: <reason>`
message, when the manifest is missing, invalid, describes another package or
does not declare the file; when the size or SHA-256 differs; or when a bundle
directory, the manifest or the executable is a link or is writable by a
non-root user. Paths with empty, `.` or `..` components are refused.

Any other path is an **unmanaged** development executable with no
authenticated digest. It runs only with the explicit `--developer-mode`
option (off by default), unverified and with the caller's permissions:

```text
wasm --developer-mode /temporary/application.wasm
```

After the checks of a managed executable, the runner gives its task the name
`package/<package>`. A device that uses the program that opens it gets this name. The
task of an unmanaged executable keeps the name of the runner, because its file
name is not verified.

`--developer-mode` never relaxes the checks on managed executables. This is
load-time validation, once per load; it is not a runtime integrity guarantee
such as fs-verity.

## Design decisions

- [0047. Run WebAssembly guests with the WAMR classic interpreter by default](../../documentation/decisions/0047-run-guests-with-wamr-classic-by-default.md)
- [0002. Keep the Wasm runtime and the guest API in Applications](../../documentation/decisions/0002-wasm-runtime-and-guest-api-in-applications.md)
- [0003. Let each application own its launcher shortcut](../../documentation/decisions/0003-app-owned-launcher-shortcuts.md)
- [0005. Release each Wasm application separately with release-plz and a signed bundle](../../documentation/decisions/0005-per-application-releases.md)
- [0007. Provide all WASI Preview 1 imports, confined to preopened directories](../../documentation/decisions/0007-wasi-preview-1-confined.md)
- [0008. Write the accepted WebAssembly feature set out in the engine, and meter execution with fuel](../../documentation/decisions/0008-explicit-engine-feature-set-and-fuel.md)
- [0009. Never start a guest with a granted identity](../../documentation/decisions/0009-no-granted-identity-for-guests.md)
- [0010. Release the WebAssembly source bytes after compilation](../../documentation/decisions/0010-release-source-bytes-after-compilation.md)
- [0014. Shrink release guests with a size profile and wasm-opt](../../documentation/decisions/0014-size-profile-and-wasm-opt.md)
- [0015. Reserve one linear memory block per guest](../../documentation/decisions/0015-one-memory-block-per-guest.md)
- [0018. Apache-2.0 licence with the crate manifest as single source](../../documentation/decisions/0018-apache-2-0-licence-with-manifest-single-source.md)
- [0023. Give guests task metrics as fixed-size records](../../documentation/decisions/0023-task-metrics-as-fixed-size-records.md)
- [0033. Wait for window events and signals without polling](../../documentation/decisions/0033-wait-for-window-events-and-signals.md)
- [0036. Build released guests with a standard library for size and abort on panic](../../documentation/decisions/0036-standard-library-for-size-and-immediate-abort.md)
- [0037. Choose the WebAssembly guest stack size per application](../../documentation/decisions/0037-per-application-guest-stack.md)
- [0038. Separate window notifications from shutdown checks](../../documentation/decisions/0038-separate-window-notifications-from-shutdown-checks.md)
- [0044. Write the WASI host once for every WebAssembly engine](../../documentation/decisions/0044-engine-neutral-wasi-host.md)
- [0045. Charge lazy translation to the guest fuel](../../documentation/decisions/0045-charge-lazy-translation-to-guest-fuel.md)
- [0046. Resume a waiting WAMR import with its result](../../documentation/decisions/0046-resume-wamr-imports-with-their-result.md)
- [0049. Serve the task metrics import on both engines](../../documentation/decisions/0049-serve-task-metrics-on-both-engines.md)
- [0058. Check an absolute real-time deadline every second](../../documentation/decisions/0058-check-the-realtime-clock-every-second.md)
- [0059. Wait for devices in WASI descriptor calls](../../documentation/decisions/0059-wait-for-devices-in-wasi-descriptor-calls.md)
- [0065. Share the MQTT frames between the guest API and the shell](../../documentation/decisions/0065-share-the-mqtt-frames-between-guests-and-the-shell.md)
- [0066. Give guests a TCP client with a deadline](../../documentation/decisions/0066-give-guests-a-tcp-client-with-a-deadline.md)
- [0093. Limit the open descriptors of each guest](../../documentation/decisions/0093-limit-the-open-descriptors-of-each-guest.md)
- [0102. Wait for descriptors in `poll_oneoff`](../../documentation/decisions/0102-wait-for-descriptors-in-poll-oneoff.md)

## Engine selection

The `engine_wasmi` and `engine_wamr` Cargo features compile their respective
engines. Xila's default engine is the WAMR classic interpreter (decision 0047):
the Platforms board crates enable `wasm-engine-wamr` by default, and Wasmi
stays one feature away for hosts that cannot build the C engine. This crate's
own `default` feature set still selects `engine_wasmi`, which the host tests
exercise; a board or host build selects its engine explicitly. Enable
`graphics` for the graphics imports. The platform selects the Core graphics
color format.

Boards with PSRAM can enable `engine_wamr_fast_interpreter`. It selects the
WAMR fast interpreter, which translates guest code into RAM before execution.
This improves execution speed but increases the load time and RAM use. Boards
without PSRAM keep `engine_wamr`, which uses the classic interpreter.

Enable `wamr_diagnostics` to debug guests. It selects the SDK features
`dump-call-stack`, `name-section`, `log` and `host-output`. They dump the guest
call stack with function names when a guest traps and emit the WAMR warnings
and errors. A guest that suspends at the instruction limit does not dump its
call stack. The SDK formats each message in C with the `vsnprintf` that the
firmware links (Core `c_support`, or `libprintf.a` when the radio libraries are
linked) into a 256-byte buffer on the stack and calls the host function `wamr_sdk_write` of this crate with a pointer
and a length. The host function drops trailing newlines and empty fragments and
writes the text to the Xila log without heap use. The SDK truncates a message
that is longer than 255 bytes. The feature is off by default because the WAMR
options and the message strings cost flash, so the board crates leave it out.
The frames show function names only for guests built with a `name` section;
released guests are built without one.

Pass `WasmiEngine::DEFAULT` or `WamrEngine::DEFAULT` to
`WasmExecutable::new`, then call `mount` to register the runner. Set the
instruction limit, Wasmi translation mode or WAMR stack size on the engine
value. The runner command accepts overrides for a single launch. A native
build can compile both engines and mount separate runners.

The browser uses Wasmi, because the WAMR C engine cannot build for the
`wasm32` browser target. The WAMR engine accepts 32-bit guests on native
targets. Its interpreter variant and page support come from the SDK features.

## WAMR classic engine

See [decision 0047](../../documentation/decisions/0047-run-guests-with-wamr-classic-by-default.md) (the default).

Build Calculator with `--target wasm32-wasip1`. Both engines provide
`xila_v1.graphics_call`, so one Calculator package works on both.
Rebuild graphics guests that use an import of another module before installing
them.
The WAMR Calculator tests need the release guest from `mise run build:applications`.
Set `XILA_APPLICATIONS_DIRECTORY` to the absolute path of the directory with the
released guests for `mise -E ci run ci:test-wamr`. With this variable, every
guest test uses the module of that directory and builds no guest.
`mise -E ci run ci:test-released-guests` runs the guest tests on Wasmi with these
modules.

An import that must wait (a graphics call, a window event, the task metrics or
a WASI call) keeps the pending operation and stops the guest before the next
instruction. The engine completes the operation. Then it writes the status in
place of the import result and resumes the guest. The SDK function
`Instance::resume_with_result` does this write. No guest memory pointer is
kept across the wait. Wasmi waits inside the host and returns the status of the
same call.

The SDK does the write only after a suspension by an import with an `i32`
result. After any other suspension, it refuses the write.

Several WAMR guests can run at the same time. Each launch owns its SDK runtime
and instance, and the runtimes share one interpreter. WAMR supports byte or
64 KiB memory pages. Its graphics calls go to the same Core executor as the
Wasmi calls. It provides every
WASI Preview 1 function through the shared WASI host, with the root directory
preopened as descriptor 3, as on Wasmi. WAMR's own WASI library stays off. It
enforces the board's source, memory and table limits. It uses
the instruction limit as a dispatch budget and applies `--stack-size` to the
interpreter stack. Deeply nested Calculator expressions can exhaust the
default 12 KiB interpreter stack
([issue 424](https://github.com/xila-project/applications/issues/424)).
`--translation` only affects Wasmi.

WAMR does not support memory64 or browser hosts.

### Run from the code store

The optional `code_store` feature selects WAMR classic and the read-only
loader. It is off by default. Do not combine it with
`engine_wamr_fast_interpreter`. Wasmi continues to use a writable copy.

Set `WamrEngine::code_store` to a function that looks up a manifest digest
on the thread that owns the store. Return a `CodeStoreEntry` for the
generation or `None` on a miss. The sealed installation record binds the
original digest to the prepared digest and `CodeStoreEntry::FORMAT`.
Prepare the verified original with `Runtime::prepare_binary`. Discard
the buffer on error. Keep the original file unchanged. The fallback
prepares its verified RAM copy before loading it. Observe the mapping
requirements of `CodeStoreEntry::new`. The lease stays live until WAMR unloads
the module. Keep the protected executable file in the bundle. The runner
checks its metadata on a hit and reads and verifies the file on a miss.

No board supplies the lookup yet. [Decision 0077](../../documentation/decisions/0077-bind-code-store-entries-to-package-transactions.md)
describes how the package installer fills the store.

### Update the WAMR forks

Xila depends on two forks until upstream contains what it needs
([issue 423](https://github.com/xila-project/applications/issues/423)):
[WAMR](https://github.com/AlixANNERAUD/wasm-micro-runtime) and the
[Rust SDK](https://github.com/AlixANNERAUD/wamr-rust-sdk). The SDK uses the WAMR
fork as a Git submodule. Each fork has:

- A branch `xila/integration`: upstream `main` plus the Xila patches. You can
  rebase and force-push it at any time.
- Annotated tags `xila-integration-<date>`, with an optional `.<number>` suffix
  for a second state on the same day: one for each state that Xila pins,
  with the same name in both forks. The WAMR submodule of the SDK tag is the
  commit of the WAMR tag. Never move or delete a tag, and never delete a fork.
  Xila lockfiles reference these commits.

`Cargo.toml` pins the SDK by tag. To pin a new state, run the commands below
from an Applications checkout without local changes. The tests need CMake,
Clang, wabt, the [WASI SDK](https://github.com/WebAssembly/wasi-sdk/releases)
(set `WASISDK_ROOT` if it is not in `/opt/wasi-sdk`) and the Node dependencies
(`mise -E ci run ci:deps-npm`).

1. Clone the forks. Set `FORKS` to an absolute path outside this checkout.

   ```sh
   export FORKS="$HOME/wamr-forks"
   git clone https://github.com/AlixANNERAUD/wasm-micro-runtime "$FORKS/wamr"
   git clone https://github.com/AlixANNERAUD/wamr-rust-sdk "$FORKS/sdk"
   git -C "$FORKS/wamr" remote add upstream https://github.com/wasm-micro-runtime/wasm-micro-runtime
   git -C "$FORKS/sdk" remote add upstream https://github.com/wasm-micro-runtime/wamr-rust-sdk
   ```

2. Fetch, then switch to the integration branches. `switch -C` discards local
   commits of an earlier attempt.

   ```sh
   submodule=crates/wamr-sys/wasm-micro-runtime
   for name in wamr sdk; do
     git -C "$FORKS/$name" fetch origin
     git -C "$FORKS/$name" fetch upstream
     git -C "$FORKS/$name" switch -C xila/integration origin/xila/integration
   done
   git -C "$FORKS/sdk" submodule update --init
   ```

3. Rebase the WAMR patches. The result is a linear patch stack. Drop a patch
   that upstream now contains (`git rebase --skip`).

   ```sh
   git -C "$FORKS/wamr" rebase upstream/main
   ```

4. Rebase the SDK patches.

   ```sh
   git -C "$FORKS/sdk" rebase upstream/main
   ```

   At a `Cargo.lock` conflict, keep the upstream file (`ours` during a rebase):
   `git -C "$FORKS/sdk" checkout --ours Cargo.lock`. At a submodule conflict,
   take the new WAMR head:
   `git -C "$FORKS/sdk" update-index --cacheinfo "160000,$(git -C "$FORKS/wamr" rev-parse HEAD),$submodule"`.
   Then run `git add` on the resolved files and `git rebase --continue`.

5. Move the SDK submodule to the new WAMR head. Skip the commit if the
   submodule does not change.

   ```sh
   git -C "$FORKS/sdk/$submodule" fetch "$FORKS/wamr" xila/integration
   git -C "$FORKS/sdk/$submodule" switch --detach FETCH_HEAD
   git -C "$FORKS/sdk" commit -m "build(wamr-sys): update WAMR" "$submodule"
   ```

6. Test the forks. The first command runs the WAMR unit test suites that differ
   from upstream.

   ```sh
   tools/wamr_forks.sh test "$FORKS/wamr" "$FORKS/wamr-build"
   (cd "$FORKS/sdk" && cargo test --lib)
   ```

7. Test Xila with the local SDK, then remove the temporary patch.

   ```sh
   printf '\n[patch."https://github.com/AlixANNERAUD/wamr-rust-sdk"]\nwamr-rust-sdk = { path = "%s" }\n' "$FORKS/sdk" >> Cargo.toml
   cargo fetch
   mise run build:applications
   mise -E ci run ci:clippy-wamr
   XILA_APPLICATIONS_DIRECTORY="$PWD/target/wasm32-wasip1/release-wasm" mise -E ci run ci:test-wamr
   git checkout Cargo.toml Cargo.lock
   ```

8. Push both branches and create the two tags. Add a suffix such as `.2` for a
   second state on the same day. If the SDK push fails after the WAMR push, run
   the command again with a new tag name.

   ```sh
   tag="xila-integration-$(date +%F)"
   tools/wamr_forks.sh tag "$FORKS/wamr" "$FORKS/sdk" "$tag"
   ```

9. Set the new `tag` of `wamr-rust-sdk` in `executables/wasm/Cargo.toml`. Relock,
   repeat the two WAMR tasks of step 7 and commit.

   ```sh
   cargo update -p wamr-rust-sdk -p wamr-sys
   ```

Exit condition: when upstream WAMR and `wamr-rust-sdk` contain the changes of
[issue 427](https://github.com/xila-project/applications/issues/427) that Xila
needs, depend on upstream and remove this section and `tools/wamr_forks.sh`.
Keep both forks and their tags, because published Xila versions need them.
