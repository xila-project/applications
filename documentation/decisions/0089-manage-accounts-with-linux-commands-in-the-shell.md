# 0089. Manage accounts with Linux commands in the shell

- Status: Accepted
- Date: 2026-12-25
- Source: Recorded ([Issue 296](https://github.com/xila-project/applications/issues/296))
- Crates: `xila-command-line-shell`
- Review trigger: the Users tab of Settings needs the same operations, or Core stores an account without a password.

## Context

Core has the operations for accounts and groups ([Core 1024](https://github.com/xila-project/core/issues/1024)), but no interface uses them. They need a task that runs as root. Account records are readable by root only.

## Decision

The shell has nine built-in commands with the names and the common options of Linux: `useradd`, `usermod`, `userdel`, `passwd`, `groupadd`, `groupdel`, `gpasswd`, `id` and `groups`. The Cargo feature `account-commands` adds them and the Core feature `user_management`. The first change adds `passwd`, `id` and `groups`. The second change adds the other commands.

1. **Identity.** A command that changes an account or a group needs root, through `sudo`. `sudo` accepts these built-in commands, as it accepts `time_zone`. `id` and `groups` need no right. `passwd` without a name changes the password of the caller, without `sudo`.
2. **Order.** The shell reads the arguments, checks the identity, then checks the names of the account and the groups. Only then it asks for a password. A command that cannot work asks for nothing.
3. **Passwords.** No option takes a password. The shell uses the prompt of `sudo`: it reads only from a terminal whose echo is off, and it erases the buffer. `passwd` for the own account first checks the current password, with the retry limit that login and `sudo` share.
4. **Root task.** Each change runs in a task of its own with the root identity, and the task ends with the change. The shell task keeps its identity. Control+C does not stop a change that started.
5. **Rules in Core.** Core refuses the removal of the last administrator, a reserved group and a primary group. The shell prints the error of Core. Only one message is different: when the home of a new account exists, the message names `/users/NAME`, because the error of Core has no path.

Differences from Linux:

- `useradd` asks for the password, because Core creates no account without one. It always creates the home, so `-m` changes nothing.
- `usermod -L` discards the password. There is no `-U`: `sudo passwd NAME` gives a new password and permits the login again.
- `userdel` works when the user has a session. The running tasks keep their identity.
- A command with more than one change stops at the first error. The changes before it stay.

## Rejected alternatives

- One command `user` with subcommands. The commands of Linux are known, and Core follows the same model.
- Programs in `/applications/executables`. `sudo` could start them without a change, but each program needs its own code for the hidden prompt and its own file.
- The normal dispatch of built-in commands. It gives a command no access to the hidden prompt, and `sudo` cannot give it another identity.

## Impact on the design priorities

- RAM: no static data. The state of a command exists only while it runs.
- Flash memory: 45,960 bytes for the nine commands in a shell without its other default features. `passwd`, `id` and `groups` take 19,008 of these bytes. Measured on 25 December 2026 for `thumbv7em-none-eabihf` with `tools/size_probe`. Each board crate decides if it enables the feature. Without it, the shell has no code for these commands.
- Security: a password is never in the arguments, the environment or the log. `sudo` logs the caller and the command.
