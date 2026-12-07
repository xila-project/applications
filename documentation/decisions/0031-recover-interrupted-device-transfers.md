# 0031. Recover interrupted device transfers in the shell

- Date: 2026-12-07
- Status: Accepted
- Issues: [Tools #30](https://github.com/xila-project/tools/issues/30),
  [Core #1127](https://github.com/xila-project/core/issues/1127) (item 4)

## Context

[Core decision 0347](https://github.com/xila-project/core/blob/cb6f2aceaf7bdc0bfd6ecad68c1fea8bdebd0021/documentation/decisions/0347-transfer-files-over-the-console.md)
specifies the console protocol and the responder's privilege and enable rules.
It also specifies an exclusive staging file named `<path>.transfer`. A reset
can leave this file behind. File timestamps cannot reliably distinguish a
staging file from an earlier boot because a board can start without valid
wall-clock time.

## Decision

The responder reports a staging-name collision and leaves the existing entry
in place. The error tells the operator to remove the staging entry in the
device shell if an interrupted write left it behind. The operator must check
that no session is using the entry before removing it.

All file requests use absolute paths in the device virtual file system.
The responder rejects empty, dot and dot-dot path components. It pins the
destination directory for the write and uses relative names for creation,
replacement and cleanup. This keeps those steps in the same directory if
another task changes an ancestor. Use a destination directory whose entries
and staging file only trusted users can change.

The responder opens the staging file exclusively, with final symbolic link
lookup disabled. A successful size and digest check permits a single
replacement rename. For errors that the session can handle, the responder
closes the staging file and attempts to remove it. A reset or cleanup error
can require manual recovery.

## Consequences

An operator can recover after a reset without discarding the previous
destination. Recovery needs access to a device shell. An entry left by a
different session or program is preserved until an operator checks it.
