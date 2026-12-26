# 0057. Change the own password in a short-lived root task

- Status: Accepted
- Date: 2026-12-23
- Source: Recorded ([Applications #608](https://github.com/xila-project/applications/issues/608))
- Crates: `xila-shell-authentication`, `xila-settings`, `xila-command-line-shell`
- Changed: 2026-12-26, the check and the change are one operation of Core
- Review trigger: a third interface changes the own password

## Context

Account records are readable by root only. Settings runs as the logged-in
user, so it can neither check nor change the password of that user. The
set-user-identifier permission does not give a user the root identity.

## Decision

`xila-shell-authentication` provides `run_as_root`, which runs one operation
in a short-lived task with the root identity. `sudo` uses it to check a
password. `change_own_password` uses it to change the password against the
retry limit of [0055](0055-share-shell-password-retry-limits.md). The user
comes from the identity of the calling task. The caller cannot name a user.

One operation of Core, `verify_and_change_user_password`, checks the current
password and sets the new one. It holds the lock of the accounts and finds the
account by its identifier
([Core #1525](https://github.com/xila-project/core/issues/1525)). `passwd` uses
the same operation in a root task of its own
([0089](0089-manage-accounts-with-linux-commands-in-the-shell.md)). The retry limit stays in
Applications.

## Impact

- Security: the identity of the calling task never changes. The root identity
  ends with the new task, also when the operation fails or the caller stops
  waiting. A change that started runs to its end. Native applications are
  trusted and can change the identity of a task, so this is not a barrier
  against them.
- Retry limit: the Password tab is not a way to guess a password without a
  delay.
- RAM and flash memory: one task exists only during the operation.
- Maintainability: `sudo` and Settings share the code that takes the root
  identity.

## Rejected alternatives

- Two operations of Core, one for the check and one for the change. An
  administrator can change the account between them.
- Records that their owner can write. A user could then also change the
  identifier, the group and the login state.
- An elevation prompt. A user without administrator rights could still not
  change their password.

## Consequences

The root account has no password record, so the tab refuses it.

If an administrator renames the account before the change, the change follows
the account. If an administrator sets a new password first, the current
password that the user gave is wrong, and the change stops.
