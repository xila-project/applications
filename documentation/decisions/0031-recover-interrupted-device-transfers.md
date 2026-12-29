# 0031. Recover interrupted device transfers

- Date: 2026-12-07
- Status: Accepted (mode rule superseded by 0069)
- Issues: [Tools #30](https://github.com/xila-project/tools/issues/30),
  [Core #1127](https://github.com/xila-project/core/issues/1127) (item 4),
  [Applications #375](https://github.com/xila-project/applications/issues/375)

## Context

[Core decision 0347](https://github.com/xila-project/core/blob/cb6f2aceaf7bdc0bfd6ecad68c1fea8bdebd0021/documentation/decisions/0347-transfer-files-over-the-console.md)
specifies the console protocol and the responder's privilege and enable rules.
It also specifies an exclusive staging file named `<path>.transfer`. A reset
can leave this file behind. File timestamps cannot reliably distinguish a
staging file from an earlier boot because a board can start without valid
wall-clock time.

## Decision

The responder reports a staging-name collision and leaves the existing entry
in place. A session with all rights can remove the entry with a `Remove`
request for the staging path. The operator must check that no session is using
the entry before removing it. Until 29 December 2026 the responder refused this
request and gave an `rm` command for the device shell. A host without a shell
could not use that command.

When a session removes the entry of a transfer that runs, that transfer fails
at its end with `NotFound` and does not change the destination. A new transfer
to the same path can start before that end, and it succeeds. The responder
reads the inode of the file at the start of the write, because an open file of
LittleFS gives no statistics after an error of the storage. It compares this
inode with the inode of the name to know if the entry is still its own. It
checks the size and the digest before it closes the file, and it removes a
refused entry before it closes the file.

The comparison and the rename or removal are two steps. If another session
replaces the entry between them, the older session can remove the new entry, or
put the new file in place when that file is already complete and checked. On
LittleFS, an incomplete file is not put in place, unless the storage also has an
error between the two steps. When the older upload puts the new file in place,
it reports success and the newer one gets `NotFound`.

All file requests use absolute paths in the device virtual file system.
The responder rejects empty, dot and dot-dot path components. It pins the
destination directory for the write and uses relative names for creation,
replacement and cleanup. This keeps those steps in the same directory if
another task changes an ancestor. Use a destination directory whose entries
and staging file only trusted users can change.

The responder opens the staging file exclusively, with final symbolic link
lookup disabled. Before it accepts data, it sets the staging file's mode
through the open handle. It copies the read, write and execute bits of an
existing regular file. It uses `0644` for a new file. A successful size and
digest check permits a single replacement rename. When root replaces a
file, the responder keeps the owner and group. If this requires a change to
the staging file's ownership, each directory in the path must be controlled
by root. Core applies ownership changes by path. The responder rejects the
replacement if the path fails this check. On a handled error, it closes the
staging file and attempts to remove it. A reset or cleanup error can require
manual recovery.

The responder saves the input terminal attributes and selects raw input
before it sends the welcome frame. It restores the saved attributes when it
runs a program and when the session exits.

For a download, the responder checks for Control+C before it sends each
data frame or the final digest. The check reads available input without
waiting. On interruption, the responder closes the file and ends the
session without sending the final digest ([Applications #552](https://github.com/xila-project/applications/issues/552)).

With the Cargo feature `terminal-interrupt`, the responder starts a program
with the terminal interrupts of its parent, as the shell does
([0063](0063-select-the-interactive-shell-for-terminal-interrupts.md)). The
terminal is in canonical mode while the program runs, so the console driver
finds Control+C and interrupts the program and the responder. The responder
sends the exit status, then ends the session. The host sends Control+C one
time and expects the shell, as during a download. The protocol does not
change. The feature is off by default. A time limit in the `Run` request was
rejected, because it stops a correct program that needs more time (25 December
2026).

## Consequences

An operator can recover after a reset without discarding the previous
destination. Recovery needs a session with all rights. An entry left by a
different session or program is preserved until an operator checks it.

The responder reads regular files and keeps the session open when a read
request names a device, pipe or directory. It marks a directory entry name
with `...` when the name exceeds the 255-byte protocol field. LittleFS uses
255 bytes by default. Other file systems, including the memory file system,
can return longer names.

## Known limitations

- A new uploaded file has mode `0644`. `run` requires an existing executable.
  [Core #1132](https://github.com/xila-project/core/issues/1132) tracks a file
  mode field for uploads.
- `run` waits for the program to exit before it resumes the transfer session.
  Without `terminal-interrupt`, Control+C cannot interrupt that program. With
  it, interrupts are cooperative. A program that ignores them or selects raw
  input holds the console until it exits.
