# 0016. Share the JSON and HTTP response readers of the guests

- Status: Accepted
- Date: 2026-11-28
- Source: Recorded (https://github.com/xila-project/applications/pull/245, https://github.com/xila-project/applications/issues/243)

## Context

Dashboard and Home Assistant each carried a nearly identical streaming JSON reader (about 534 and 544 lines) and a nearly identical HTTP response reader over the virtual file system. Two copies of parsing code in two Wasm guests drift apart and cost flash memory twice.

## Decision

The existing streaming JSON reader and the virtual file system HTTP response reader move into one internal library, `libraries/wasm_response`, so both guests use them without adding them to the Wasm runtime or the guest SDK. The limits stay per caller: a 4 KiB response header limit, a 2 MiB streaming body limit, and the 64 KiB Home Assistant template limit; the whole-body reader caps buffer growth at the caller's limit and reports `TooLarge` on every later read after the first failure. Endpoint validation, request construction, HTTP status handling and user-facing errors stay in each guest, and the HTTP device still decodes the response body. Weather keeps its own reader: it has a 2 KiB header limit, distinct error messages and a reused full-body buffer, so sharing would change that path for no gain.

## Impact on the design priorities

- RAM: the readers stream; the body limit is a counter, not a reservation. Per-instance buffers stay the same.
- Flash memory: measured `wasm-opt` output drops from 225,476 B to 217,040 B for Dashboard and stays about equal for Home Assistant (175,107 B to 174,893 B); the reduction audit estimated 720 to 820 lines removed across the two guests.
- CPU time: no change; the same streaming path runs.
- Security and stability: the limits are enforced on every read, not only on buffer refill, so an oversized body cannot slip through after the first error.
- Maintainability: one JSON reader and one HTTP response reader for all guests that need them; the decision to swap the JSON parser for a smaller crate (core-json) stays open until a measured Wasm size and RAM comparison shows a gain.

## Alternatives that were rejected

- Keeping one reader per guest: rejected; the two readers were identical except for comments.
- Sharing the reader with Weather: rejected; its limits and errors differ and the sharing would change its path.
- Replacing the JSON reader with `core-json` now: deferred until a measured comparison on the same input shows smaller Wasm and lower peak RAM.

## Consequences

New network guests use `libraries/wasm_response` instead of writing their own reader. The crate stays out of `xila-wasm` so the runtime does not grow.

## References

- https://github.com/xila-project/applications/pull/245
- https://github.com/xila-project/applications/issues/243
- `libraries/wasm_response/`
- `executables/dashboard/src/`, `executables/home_assistant/src/`
