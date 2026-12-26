# 0098. Serve files over HTTP with a native service

- Status: Proposed
- Date: 2026-12-26
- Source: [Core issue 1436](https://github.com/xila-project/core/issues/1436), option 2
- Crates: `xila-web-server`
- Review trigger: Core gives the free memory to a native program, a board loads native programs, or a WebAssembly guest can listen.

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
  complete body in memory, so the program writes the head of its answer itself.
- **End of a connection.** The close function of Core discards unsent bytes.
  The program first ends its side, then waits for the client until the limit of
  5 seconds. A connection that ends before the complete answer gets a reset.
- **Status.** The answer has the time since the start. The free memory is
  absent, because the native interface has no function for it. The version is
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

- RAM: the segments of the program, its stack with one buffer of 1024 bytes,
  and the socket buffers of Core. Nothing if the package is not installed.
- Flash memory: only the package. The firmware does not change.
- Security: the service cannot connect to another device, and reads only its
  home. It has no login, so the site must contain only public files.

## Limits

No board loads native programs today. A package has one target, so each
processor needs its own package. The README of the program has the other limits.
