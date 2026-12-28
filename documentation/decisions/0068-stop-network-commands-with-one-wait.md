# 0068. Stop the network commands with one wait

- Status: Superseded by [0105](0105-stop-each-shell-command-at-one-place.md)
- Date: 2026-12-24
- Source: Recorded ([Issue 675](https://github.com/xila-project/applications/issues/675))
- Crates: xila-command-line-shell
- Review trigger: Core gets a control command that cancels a Wi-Fi scan or a connection attempt

## Context

Control+C asks a command to stop (decision 0063). A built-in command runs in the shell task, so the shell cannot stop it from outside. `ping`, `dns_resolve`, `web_request` and `wifi` waited until their own timeouts.

## Decision

- The macro `unless_stopped` waits for a future or for the stop request. After a stop request, it drops the future. `sleep` and the network commands use it.
- `ping`, `dns_resolve` and `web_request` put their complete command in this wait.
  - A dropped socket leaves the socket set of its interface.
  - A dropped name query frees its slot.
  - A dropped device file closes. The close cancels the HTTP request.
- `wifi` puts only its waits for the radio in this wait. It does not drop the password input, because that input must restore the terminal echo.
- The macro expands to the plain wait without the feature `terminal-interrupt`.

## Impact on the design priorities

Flash memory and static RAM of the size probe `shell_full` for `thumbv7em-none-eabihf`, in bytes, on 2026-12-24 at base f2243fb:

| `terminal-interrupt` | Flash before | Flash after | Static RAM |
| --- | --- | --- | --- |
| Off | 336878 | 336878 | 128, no change |
| On | 338582 | 340406 (+1824) | 128, no change |

The probe does not measure the size of the task futures.

## Alternatives that were rejected

- An `async` function around each command. It cost 3448 bytes of flash with the feature off.
- Drop the command from the shell. `wifi connect` can then leave the terminal echo off.

## Consequences

- The Wi-Fi controller completes each operation that it accepted. A stopped `wifi scan` lets the scan finish. A new scan or connection fails until then. A stopped `wifi connect` can still join the network and save it.
- A stopped `wifi forget` keeps the saved network if the command stopped during the disconnection.
- A stopped `web_request` with output can leave a partial response on the screen.

## References

- [Issue 675](https://github.com/xila-project/applications/issues/675)
- [Decision 0063](0063-select-the-interactive-shell-for-terminal-interrupts.md)
