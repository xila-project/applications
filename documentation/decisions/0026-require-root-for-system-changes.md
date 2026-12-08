# 0026. Require root for package and time zone changes

- Status: Accepted
- Date: 2026-12-02
- Source: Recorded (https://github.com/xila-project/applications/issues/301)
- Crates: `xila-package-application`, `xila-command-line-shell`, `xila-settings`
- Review trigger: Settings adds graphical elevation (applications#302)

## Context

The account model gives each user a private group. The `sudo` group lets its
members authenticate to run a command as root. Package previously elevated
its own task. Core already requires root to set the system time zone.

## Decision

Package checks the current task for root before any package or repository
change. This supersedes the authorization rule in record 0012. Core rejects
set-user-ID launches by non-root users. Read-only package commands remain
available to all users.

The Shell allows `sudo time_zone` when the time zone command is built in. It
checks the arguments and the target user before it asks for the password.
It runs the same command code in a separate task with the authenticated target
identity. External commands still use the fixed executable directory from
record 0022. Settings shows the current zone and local time to all users.
It creates time zone editors only for root.

## Impact on the design priorities

Package removes its group lookup, allocation and identity changes. Settings
omits the editor widgets for non-root users. The Shell needs a short-lived
task for `sudo time_zone`. It reuses the time zone command code and Core's
root check. The Shell keeps the caller's identity.

The flash memory figures below are the sum of the `text` sections that
`llvm-size` reports for the Shell library archive. The build is a release build
for `thumbv7em-none-eabihf`. The "off" column uses `--no-default-features`. The
"on" column uses `--no-default-features --features time-zone-command`. Each
figure is the sum of the `text` column of `llvm-size --totals` on the
`libxila_command_line_shell.rlib` archive that the build writes. The baseline is
`main` at commit `ee15887`, before this change.

| Shell archive | `time-zone-command` off | `time-zone-command` on |
|---|---|---|
| Baseline | 484,354 bytes | 495,967 bytes |
| This change | 484,660 bytes | 512,951 bytes |

With the feature on, this change adds 16,984 bytes. With the feature off, it
adds 306 bytes. The archive is measured before firmware linking, which can
discard unused code. The linked firmware was not measured.

The `sudo` future grows by 16 bytes. The time zone task's future uses 1,856
bytes while the task runs, before allocator overhead.

## Alternatives that were rejected

- Elevate Package internally for members of `sudo`. This bypasses the
  authentication step for system changes.
- Allow all built-ins under `sudo`. Most built-ins act on the caller's Shell.
  The time zone command can run in a separate task without changing the Shell.
- Make the time zone setter a separate executable. Each platform would have
  to mount that executable in addition to the existing built-in.

## Consequences

Users run `sudo package` for package and repository changes. They run
`sudo time_zone VALUE` in the Shell to set the system time zone. The Settings
window provides a read-only view for non-root users.
