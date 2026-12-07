# 0032. Confirm factory reset in the shell and Settings

- Status: Accepted
- Date: 2026-12-07
- Source: [Applications #372](https://github.com/xila-project/applications/issues/372)
- Crates: `xila-command-line-shell`, `xila-settings`
- Review trigger: Core can prevent concurrent file system mounts during a reset, or firmware can queue a reset for the next boot.

## Context

[Core decision record 0348](https://github.com/xila-project/core/blob/cac37c025fd975e46e06a4858d3811554d5d46d0/documentation/decisions/0348-factory-reset-and-password-recovery.md)
defines the reset and password recovery operations. A running system can erase
personal data with the Core operation if the mount table stays stable
during the reset. Password recovery uses the firmware boot prompt.

## Decision

The shell and Settings each offer an opt-in `factory-reset` Cargo feature.
Both enable `xila/recovery`. Enable them only in firmware that never mounts
a file system after boot. That firmware must support restart.

The shell requires root and terminal input. It refuses pipes and regular
files before the prompt. Type `yes` followed by Enter to confirm. End of
input cancels the command. The terminal has no control to discard pending
input, so a `yes` line already typed or pasted into its buffer still counts
as confirmation.

The Settings General tab shows the entry to root and requires a separate
confirmation action. It shows a progress message during the reset. Both
prompts list the data that the reset erases and tell the user that mounted
file systems stay.
Each caller checks restart support before it erases data and requests a
restart when Core returns success. A reset error leaves the entry available
for another attempt. If the restart request fails, restart the device
manually to reload the account records.

## Alternatives

- Run factory reset only at boot. This supports boards that can mount file
  systems at runtime. It requires the user to enter the firmware recovery
  prompt or firmware to accept a reset request for the next boot.
- Enable the application features by default. This would give boards with
  runtime mounts a reset path that cannot guarantee Core's mount requirement.
- Add a confirmation bypass for scripts. The shell requires confirmation on a
  terminal for every invocation.

## Consequences

With the features off, the shell does not register `reset` and Settings
does not create the reset controls. The features add no persistent storage
format. Core controls the deletion order and keeps mounted file systems.
