# 0057. Change the own password in a short-lived root task

- Status: Accepted
- Date: 2026-12-23
- Source: Recorded ([Applications #608](https://github.com/xila-project/applications/issues/608))
- Crates: `xila-shell-authentication`, `xila-settings`, `xila-command-line-shell`
- Review trigger: a `passwd` command or a third interface needs the operation
  in Core ([Applications #296](https://github.com/xila-project/applications/issues/296))

## Context

Account records are readable by root only. Settings runs as the logged-in
user, so it can neither check nor change the password of that user. The
set-user-identifier permission does not give a user the root identity.

## Decision

`xila-shell-authentication` provides `run_as_root`, which runs one operation
in a short-lived task with the root identity. `sudo` uses it to check a
password. `change_own_password` uses it to check the current password against
the retry limit of [0055](0055-share-shell-password-retry-limits.md) and then
to set the new one. The user comes from the identity of the calling task. The
caller cannot name a user.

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

- A Core operation for the own password. It puts the privileged code in one
  place, but it needs a Core change that no other caller needs yet.
- Records that their owner can write. A user could then also change the
  identifier, the group and the login state.
- An elevation prompt. A user without administrator rights could still not
  change their password.

## Consequences

The root account has no password record, so the tab refuses it.

The check and the change are two operations of Core, and the change finds the
account by its name. An administrator can change the account between them:

- If the administrator renames the account and gives its name to another
  account, the change sets the password of the other account.
- If the administrator sets a new password, the change replaces it.

A user cannot cause this alone, and the time between the two operations is
short. [Core #1525](https://github.com/xila-project/core/issues/1525) tracks
one operation that does both under one lock.
