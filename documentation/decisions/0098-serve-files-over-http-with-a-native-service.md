# 0098. Serve files over HTTP with a native service

- Status: Proposed
- Date: 2026-12-26
- Source: [Core issue 1436](https://github.com/xila-project/core/issues/1436), option 2
- Crates: `xila-web-server`
- Review trigger: Core completes issue 1581, 1582, 1583, 1584 or 1586, a board loads native programs by default, or a WebAssembly guest can listen.

## Context

A device without a display needs a page that a browser can open. The issue
decided a package with its own user and the right to listen, and its limits.

## Decision

- **Native program.** A guest has no function to listen, so the program is a
  static position-independent file for the native loader. It uses only the raw
  interface `xila-sys`, and allocates no memory.
- **Files.** The program serves the directory `site` in the home of its user.
  Its only directory capability is this home. It opens one segment of a target
  at a time and refuses a symbolic link in each one, so a link of the host
  cannot lead out of the site either.
- **Requests.** `xila_http` parses the request. Its response writer needs the
  complete body in memory, so the program writes the head of its answer itself
  ([Core issue 1584](https://github.com/xila-project/core/issues/1584)).
- **End of a connection.** The close function of Core discards unsent bytes.
  The program first ends its side, then waits for the client for 5 seconds at
  most. A connection that ends before the complete answer gets a reset.
- **Time.** The request has 5 seconds. Each write of the answer has 5 seconds
  without progress, so a large file can cross a slow link. The complete exchange
  has 60 seconds, so one slow reader does not hold the only connection.
- **Network.** While no interface is up, the program tries to listen each
  second, because a device can start its services before its network. It
  replaces a listener without a client after 30 seconds. An incomplete handshake
  otherwise blocks the listener without a limit
  ([Core issue 1581](https://github.com/xila-project/core/issues/1581)).
- **Status.** The answer has the time since the start. The free memory is
  absent, because the native interface has no function for it
  ([Core issue 1583](https://github.com/xila-project/core/issues/1583)). The version is
  absent until the file `show-version` exists. A file in the home stays after
  an upgrade, and needs no parser.
- **Build.** `tools/build_native.sh` uses the nightly compiler of the locked
  Core revision, because the standard library needs position-independent code.
  It applies the image checker of the same revision. Continuous integration
  builds three targets, and signs the package of one with a throwaway key.

## Alternatives that were rejected

- A part of the firmware. Each board would pay for it, and an update would need
  new firmware.
- More than one connection at a time. Each one needs a stack or a state
  machine, and more socket buffers.
- A different answer for each error. It shows which files exist.

## Impact on the design priorities

- RAM: 283264 bytes on the native example, with its stack of 256 KiB for native
  programs, and 31144 bytes on the Espressif developer firmware, with 16 KiB.
  This is the stack, the image of the program, and 4096 bytes of socket buffers:
  2048 for the client and 2048 for the listener. Two socket states, the process
  state and the small handles that Core allocates for each request come in
  addition, and are not measured yet. During the start, Core also holds the file
  of the program in RAM. Nothing if the package is not installed.
- Flash memory: only the package. The firmware does not change.
- Security: the service cannot connect to another device, and reads only its
  home. It has no login, so the site must contain only public files.

The builds of 2026-12-26 gave these sizes. The image has the addresses of all
segments, with the gaps between them. The x86-64 image has a gap, because its
data starts on a page of 4096 bytes. The Arm and RISC-V images are calculated
from the sizes of the segments and the alignment of 16 bytes.

| Target | File (bytes) | Image in RAM (bytes) | Writable part (bytes) |
|---|---:|---:|---:|
| `x86_64-unknown-linux-gnu` | 14616 | 17024 | 640 |
| `thumbv7em-none-eabihf` | 10600 | 9668 | 308 |
| `riscv32imac-unknown-none-elf` | 11648 | 10664 | 312 |

## Limits

On a board, only developer firmware loads native programs, and it also needs its
feature `services`. No board has run the service yet. The build does not support
Xtensa processors, for example the ESP32-S3. The service listens on one
interface ([Core issue 1582](https://github.com/xila-project/core/issues/1582)).
A package has one target, so each processor needs its own package. The README of the program has the other limits.
