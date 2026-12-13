# 0049. Serve the task metrics import on both engines

- Status: Accepted
- Date: 2026-12-13
- Source: Recorded ([Issue 496](https://github.com/xila-project/applications/issues/496))
- Crates: xila-wasm
- Amends: [0047](0047-run-guests-with-wamr-classic-by-default.md), which records that only the Wasmi host serves `host.xila_task_metrics`, and [0023](0023-task-metrics-as-fixed-size-records.md) and [0025](0025-limit-guest-task-metrics.md), which record that sampling uses a fixed cache and does not allocate
- Review trigger: a board returns status 4 in normal use because its heap cannot hold the sample buffers.

## Decision

The WAMR host serves `host.xila_task_metrics`. Both engines use one sampler,
with the same memory checks, status codes and rate limits. Each engine has an
adapter that stops the guest and resumes it with the status. The WAMR adapter
uses the resume of [0046](0046-resume-wamr-imports-with-their-result.md).

The `task_metrics` feature gates the sampler. Without the feature, both engines
register a stub that returns status 3. A guest that imports the call starts.

Static RAM holds only the state that stays between samples: the time of the
next attempt and the executor identifiers. Each sample allocates the record
buffers on the heap and frees them before the guest resumes. The executor
buffer has 4 records. The task buffer has the task capacity of the guest, at
most 32 records. A guest without the per-task grant gets no task buffer. A
failed allocation returns status 4. The failed call uses its sampling attempt.

## Reasons

- WAMR classic is the default engine on the Xtensa boards.
- One guest binary starts on both engines, with or without the feature.
- The record buffers live only during one synchronous call. As static data,
  they take 1,760 bytes of RAM on every board, also when no guest samples.

## Measurements

Full `wt32-sc01` firmware on 13 December 2026, Platforms `5aca6433`,
`release-embedded`, Applications `68532d6` with and without this change, sizes
in bytes:

| Engine | `task_metrics` | Applications | Application image | `.bss` |
|---|---|---|---|---|
| WAMR classic | off | Without the change | 2,126,608 | 101,152 |
| WAMR classic | off | With the change | 2,126,672 | 101,152 |
| WAMR classic | on | Without the change | 2,127,104 | 101,152 |
| WAMR classic | on | With the change | 2,133,696 | 101,288 |
| Wasmi | off | Without the change | 2,816,400 | 101,108 |
| Wasmi | off | With the change | 2,816,400 | 101,108 |
| Wasmi | on | Without the change | 2,822,896 | 103,008 |
| Wasmi | on | With the change | 2,820,912 | 101,248 |

The heap use of a sample is computed, not measured: 224 bytes for the executor
buffer, and at most 1,536 bytes for the task buffer.

## Impact on the design priorities

- RAM: with the feature, the sampler adds 136 bytes of static RAM on WAMR and
  140 bytes on Wasmi. A sample takes at most 1,760 bytes of heap for the time
  of the call. Each guest holds its sampling policy and one pending request in
  its state.
- Flash memory: with the feature, the WAMR image grows by 7,024 bytes and the
  Wasmi image by 4,512 bytes. Without the feature, the WAMR stub adds 64 bytes.
- CPU time: a sample suspends the interpreter once, and allocates and frees at
  most two buffers. The 50 ms limit of the board bounds this work.
- Security and stability: the output ranges are checked before the guest
  stops, and again before the host writes them. A full heap returns status 4
  and does not change the output.
- Maintainability: the sampler no longer depends on Wasmi types.

## Rejected alternatives

- No import on WAMR without the feature. It saves 64 bytes of flash, but a
  guest that imports the call then does not start, unlike on Wasmi.
- Record buffers in static RAM. Sampling then needs no allocation, but every
  board pays 1,760 bytes of RAM.

## Consequences

The guest interface does not change. Status 4 now also reports a full host
heap. A guest retries later, as for a rate limit.
