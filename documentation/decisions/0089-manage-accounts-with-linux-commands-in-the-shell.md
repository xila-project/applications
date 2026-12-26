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
3. **Passwords.** No option takes a password. The shell uses the prompt of `sudo`: it reads only from a terminal whose echo is off, and it erases the buffer. `passwd` for the own account asks for the current password first and checks it after the last prompt, in the operation that sets the new password ([0057](0057-change-the-own-password-in-a-root-task.md)). The retry limit is the one that login and `sudo` share. No prompt of `passwd` holds a reservation of this limit, so the user can log in or unlock a session at the same time.
4. **Root task.** Each change runs in a task of its own with the root identity, and the task ends with the change. The shell task keeps its identity. Control+C does not stop a change that started.
5. **Rules in Core.** Core refuses the removal of the last administrator, a reserved group and a primary group. The shell prints the error of Core. Only one message is different: when the home of a new account exists, the message names `/users/NAME`, because the error of Core has no path.
6. **One copy of the code.** One table and one parser read the arguments of all commands. The check of a password for `sudo` and `passwd` and all changes are operations of one task. `passwd -S` reads one account record, not the list of all accounts. `id` and `groups` do not use `users::Manager::get_user_groups`, because it links the code of a tree that no other command needs. Settings and the login do not use this task, so a board without these commands grows by less than 100 bytes.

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
- Flash memory: `passwd`, `id` and `groups` take 12,008 bytes in a shell without its other default features, and 12,800 bytes in an image with the features of a display board. Before the rule "One copy of the code", they took 19,632 and 20,032 bytes. The shared root task costs 80 and 32 bytes in the same images without the commands. Measured on 26 December 2026 for `thumbv7em-none-eabihf` with the code of `tools/size_probe`. The larger image has the shell, the graphical login, Settings and the package installer with the features of the WT32-SC01. Each board crate decides if it enables the feature. Without it, the shell has no code for these commands.
- Security: a password is never in the arguments, the environment or the log. `sudo` logs the caller and the command.
