# 0049. Serve the task metrics import on both engines

- Status: Accepted
- Date: 2026-12-13
- Source: Recorded ([Issue 496](https://github.com/xila-project/applications/issues/496))
- Crates: xila-wasm
- Amends: [0047](0047-run-guests-with-wamr-classic-by-default.md), which records that only the Wasmi host serves `host.xila_task_metrics`
- Review trigger: a guest that a board seeds must start on a WAMR build without the `task_metrics` feature.

## Decision

The WAMR host serves `host.xila_task_metrics`. Both engines use one sampler,
with the same memory checks, status codes and rate limits. Each engine has an
adapter that stops the guest and resumes it with the status. The WAMR adapter
uses the resume of [0046](0046-resume-wamr-imports-with-their-result.md).

The `task_metrics` feature gates the import. Without the feature, the WAMR
host does not register the import. A guest that imports it does not start.
The Wasmi host keeps its stub, which returns status 3.

## Reasons

- WAMR classic is the default engine on the Xtensa boards.
- A feature that is off must add no code and no static data.

## Measurements

Full `wt32-sc01` firmware on 13 December 2026, Platforms `5aca6433`,
`release-embedded`, WAMR classic, Applications `68532d6` with and without this
change:

| Applications | `task_metrics` | Application image | `.bss` |
|---|---|---|---|
| Without the change | off | 2,126,608 | 101,152 |
| With the change | off | 2,126,608 | 101,152 |
| Without the change | on | 2,127,104 | 101,152 |
| With the change | on | 2,135,664 | 103,048 |

## Impact on the design priorities

- RAM: with the feature, the sampler adds 1,896 bytes of static RAM. Each
  guest holds its sampling policy and one pending request in its state.
- Flash memory: the import adds 8,560 bytes to the application image with the
  feature, and nothing without it.
- CPU time: a sample suspends the interpreter once, as on Wasmi.
- Security and stability: the output ranges are checked before the guest
  stops, and again before the host writes them.
- Maintainability: the sampler no longer depends on Wasmi types.

## Rejected alternatives

- A stub that returns status 3 on WAMR without the feature. It gives the same
  guest behaviour as Wasmi, but it adds 64 bytes of flash to every build that
  leaves the feature off.
