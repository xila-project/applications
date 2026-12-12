# 0035. Allocate shell command futures when commands run

- Status: Accepted
- Date: 2026-12-08
- Source: Recorded (https://github.com/xila-project/applications/issues/398)
- Crates: `xila-command-line-shell`
- Review trigger: command execution allocations cause memory or latency problems on a supported board

## Context

The shell task holds a future sized for its largest suspended state.
On the Arduino Nano 33 BLE, the shell usually waits for a new input line.
Without boxing, its future reserves space for command execution at the prompt.

## Decision

Box the future that executes each line in stream mode. Also box command
dispatch when the shell starts with arguments. The dispatch allocation keeps
the script, command string and literal argument paths out of the idle future.
The shell releases each allocation after the corresponding operation.

## Impact on the design priorities

On the Nano, the linked shell executable future shrinks from 5,056 to
2,128 bytes. The stream future shrinks from 3,752 to 288 bytes. These
measurements use Rust 1.97.0 and the `release-embedded` profile, with
Platforms at `40f2ee2` and Applications at `6e1e2b5` as the baseline.
The firmware gains 224 bytes of flash and keeps the same static RAM use.
The active shell allocates once for a line in stream mode or once for
command dispatch when it starts with arguments.

## Alternatives that were rejected

Boxing stream commands alone leaves the executable future at its original
size. The script path still determines the size of `Shell::main`.
Boxing authentication would reduce it further and add an allocation at login. Decision [0048](0048-box-the-interactive-shell-command-line.md) later accepted it.

## Consequences

The authentication state now determines the size of `Shell::main` on
the Nano. The heap at an idle prompt and during one command is not yet
measured on the board. Issue #401 tracks that measurement.
