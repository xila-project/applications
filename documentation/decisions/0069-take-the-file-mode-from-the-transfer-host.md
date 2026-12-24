# 0069. Take the file mode from the transfer host

- Date: 2026-12-24
- Status: Accepted
- Source: Recorded (https://github.com/xila-project/core/issues/1132)
- Crates: xila-transfer-application
- Review trigger: the console protocol reports the mode of a device file

This record supersedes the mode rule of record
[0031](0031-recover-interrupted-device-transfers.md). The rest of that record
stays in effect.

## Context

A new uploaded file had mode `0644`. A new program could therefore not run.
Version 3 of the console protocol gives `WriteBegin` an optional mode field
with the permission bits, at most `0777`.

## Decision

The responder sets the mode of the staging file before it accepts data. It uses
the mode of the host when `WriteBegin` has one, also when the destination
exists. Without it, the responder copies the permission bits of an existing
regular file and uses `0644` for a new file. It never sets the
set-user-identifier, set-group-identifier or sticky bit. The owner rule of
record 0031 does not change. If the responder cannot set the mode, it refuses
the write and removes the staging file.

The host selects when it sends a mode. The responder has no rule of its own to
combine the mode of the host with the mode of the destination. `xila device
push` sends the bits of the local file only for a new destination, or when the
user gives `--mode`.

## Consequences

- A pushed program can run without a command in the device shell.
- A program that the host pulls and pushes back stays executable.
- A host that sends a mode can give more or fewer users access to an existing
  file. Only a user who can already replace the file can do this.

## Impact on the design priorities

- RAM and flash memory: a few instructions and two bytes in the state of
  `WriteBegin`, only with the `development_transfer` Cargo feature. Not
  measured.

## Rejected alternatives

- Ignore the mode of the host when the destination exists: `--mode` could then
  not give an existing file its execute bit.
