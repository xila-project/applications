# 0105. Stop each shell command at one place

- Status: Accepted
- Date: 2026-12-28
- Source: Recorded ([Issue 856](https://github.com/xila-project/applications/issues/856))
- Crates: xila-command-line-shell
- Supersedes: 0068
- Review trigger: a built-in command needs a longer cleanup after a stop request, or the wait moves to the task manager of Core

## Context

A built-in command runs in the task of the shell. A stop request (Control+C, the command `stop` or the shutdown) sets a signal and wakes this task, but each command must look at the signal. Decision 0068 (2026-12-24, [Issue 675](https://github.com/xila-project/applications/issues/675)) added a wait to `sleep` and to the network commands, only with `terminal-interrupt` (`shell_full` `thumbv7em-none-eabihf` probe: off 336,878 B unchanged, on 338,582 to 340,406 B, +1,824 B; an `async` wrapper per command was rejected at +3,448 B). The other commands did not have it. `cat > file` stopped the shutdown, because its file stayed open. `cat`, `grep`, `find`, `tree`, `wc`, `head`, `tail` and `cp` continued after Control+C.

## Decision

- `dispatch_user_command` runs each built-in command. It waits for the command or for the stop request, in all builds. After a stop request, it drops the command and returns the status 130.
- The shell also looks at the stop request before each command of a line, in all builds. If it skips a command, the status is 130.
- A command that must not be dropped at each await point sees the stop request itself:
  - `wifi` turns the terminal echo on again after the password input. It looks at the request after each pause between two readings of the radio.
  - `mqtt` erases the password from the memory.
  - `reset --factory` completes an erase that started.
- `sudo`, `passwd`, `id` and `groups` do not use this dispatch. `sudo` and `passwd` restore the echo, and an account change that started runs to its end.
- The shell waits for the programs, the pipeline stages and the background jobs that it started. Control+C signals the foreground command or pipeline, and the shutdown signals each task.

## What a dropped command leaves

- Files, directories, sockets and device nodes close at the drop, without a wait. A closed device node cancels its HTTP request, and a closed GPIO node releases its line.
- A file keeps the content that the command wrote before. A stopped `cp` leaves an incomplete copy, as on Unix.
- One change of the file system (`mv`, `rm`, `mkdir`, `chmod`, `ln`) has no wait in the middle.
- `time_zone` and `ip address` write a temporary file and rename it. A stop leaves the old or the new setting. The next change uses the temporary file again. A stopped `ip address` can leave an address that is active but not saved. If the network stack is busy, the command tries again after it removed the old configuration. A stop at this point can leave the interface without an address and with DHCP off, until the next change or restart.
- `stop IDENTIFIER` sends Termination, waits one second and sends Kill. A stop during this second leaves the other task without the Kill signal.
- The shell owns the redirected output and the ends of a pipe. It closes them after the command, as for each command that ends.

## Impact on the design priorities

Size probe for `thumbv7em-none-eabihf` on 2026-12-28 at base 8fd0dd71, in bytes. The static RAM does not change (112 for `shell`, 156 for `shell_full`). The probe does not measure the size of the futures.

| Features | `terminal-interrupt` | Flash before | Flash after | Difference |
| --- | --- | --- | --- | --- |
| `shell` | Off | 215528 | 215704 | +176 |
| `shell` | On | 217680 | 217512 | -168 |
| `shell_full` | Off | 356342 | 356790 | +448 |
| `shell_full` | On | 359102 | 358454 | -648 |

## Alternatives that were rejected

- A stoppable wait in each command. The next command can have the same defect, and each use costs flash memory.
- Keep the wait only with `terminal-interrupt`. The shutdown needs it in all builds.
- Drop `wifi` too. The terminal echo can then stay off.
- Remove the incomplete copy of `cp`. The old content of the destination is already lost when the copy starts, and the removal needs a wait after the stop request.

## Consequences

- A new built-in command stops without code of its own. Its author must check that the command is safe to drop at each await point.
- The command `stop` with the identifier of a shell signals only the task of this shell. The shell then waits until its program, pipeline stages and background jobs end.
- A command that never waits cannot be stopped, because no other task runs.
- A stopped built-in returns 130 also in `-c`, in a script and in a pipeline. Before, `sleep` and the network commands returned 0 there. `mqtt`, `passwd` and the password input of `sudo` keep their own status.

## References

- [Issue 856](https://github.com/xila-project/applications/issues/856)
- [Core issue 1601](https://github.com/xila-project/core/issues/1601)
- [Decision 0063](0063-select-the-interactive-shell-for-terminal-interrupts.md)
