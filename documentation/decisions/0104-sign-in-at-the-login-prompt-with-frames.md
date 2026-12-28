# 0104. Sign in at the login prompt with frames

- Status: Accepted
- Date: 2026-12-28
- Source: Recorded ([Core #1671](https://github.com/xila-project/core/issues/1671))
- Crates: xila-command-line-shell, xila-transfer-application, xila-shell-authentication
- Review trigger: a session gets fewer rights than root, or another program than the login shell reads the console before the login

## Context

Core decision record 0469 lets a host identify a board and sign in with frames of the console protocol. The frames arrive at the prompt of the login shell, because this shell owns the console before the login. This record says how the shell and the responder share the work.

The login shell runs as root before the login. A check of the identity of its task, or of a child task, thus always succeeds.

## Decision

1. The login shell only recognises frames. The `transfer` executable has the responder, and no code of it is in the shell.
2. Each login prompt recognises a valid `Hello`, also after other text on the same line. The shell discards and overwrites each other line that starts with the prefix of a frame. Of such a line, it keeps at most 15 characters. The buffer of the user name thus never grows for a frame and leaves no copy of a password on the heap.
3. The shell starts `/applications/executables/transfer` with the arguments `sign-in` and the frame of `Hello`. The responder reads this frame as its first input, so that the answer has its number.
4. The shell gives the root identity with `Launch::with_identity`, and only when its own task is root. The mark of a granted identity stays on each program that the session starts, as with `sudo`. The runtimes of untrusted code thus refuse to run as root.
5. The state of the session gives the rights before the sign-in, and never the identity of a task. One function, `Session::permits`, compares each request with this state before any other work.
6. `Authenticate` uses `shell_authentication::authenticate_host`. It is the check of the login prompt, with the same retry limit. The only difference is an account without a password: it counts as a refusal, because a host cannot set a first password with this request.
7. A member of the group `sudo` keeps the root identity of the task. For another user, the task takes the user and the primary group of this user, and never becomes root again.
8. The shell waits for the responder outside the future of the login, which is freed first. After the end, it shows the prompt again.

## Impact on the design priorities

Measured with `tools/size_probe` (`thumbv7em-none-eabihf`, `release-embedded`).

- Flash: 5,280 bytes for the shell and the responder together. With the Cargo features off, the shell grows by 64 bytes, because two callers now share the start of a program and the selection of the terminal.
- RAM: no static RAM. During a session, the future of `transfer` is 3,752 bytes, 144 bytes more than before. The future of the shell that waits for the responder is 256 bytes. The other futures of the shell do not grow by more than 8 bytes.

- CPU time: before the sign-in, the responder overwrites its line and its input after each line.
- Security and stability: a host without an account can start the responder. It can then hold the console for 60 seconds without a request, or longer when it continues to send requests. Control+C ends the session. A person at the console has the same power over the prompt today.
- Maintainability: one file in each executable has the sign-in.

## Alternatives that were rejected

- The responder in the shell. The two executables would then share a crate, and a board without a responder would pay for it.
- A one-time secret between the shell and the responder. The responder gives no right to a process that starts it, so there is nothing to protect.
- An unprivileged responder that starts a root task for each check. It needs one task for each request that writes, and the task of the shell is root in any case.
- `Session` rights from `session_is_privileged`. It reads the identity of the parent task, which is root at the login prompt.

## Consequences

- A user name or a password that starts with `~XC` does not work at a login prompt of a board with the feature `console-management`.
- A board must enable `console-management` in the shell and `console_management` in the `transfer` executable, and mount this executable. If the executable is missing, the shell shows an error and the prompt again.
- The graphical login does not read frames.

## References

- [0050. Debug over the console transfer session](0050-debug-over-the-console-transfer-session.md)
- [0069. Take the file mode from the transfer host](0069-take-the-file-mode-from-the-transfer-host.md)
- Core decision record 0469
