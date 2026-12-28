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
2. Each login prompt recognises a valid `Hello`, also after other text on the same line. The shell discards and overwrites each other line that starts with the prefix of a frame. In the line of a user name, the prefix can also follow other text, for example a part of a name: the frame can have a password, and is never a name. A `Hello` after 30 or more bytes of other text does not fit and is lost: the host sends it again after 3 seconds, on a new line. A buffer has a fixed capacity, 32 bytes for a name and 256 bytes for a password. It never grows, and the shell overwrites it when it is dropped. No copy of a password thus stays on the heap.
3. The shell starts `/applications/executables/transfer` with the arguments `sign-in` and the frame of `Hello`. The responder reads this frame as its first input, so that the answer has its number.
4. The shell gives the root identity with `Launch::with_identity`, and only when its own task is root. The mark of a granted identity stays on each program that the session starts, as with `sudo`. The runtimes of untrusted code thus refuse to run as root.
5. The state of the session gives the rights before the sign-in, and never the identity of a task. One function, `Session::permits`, compares each request with this state before any other work.
6. `Authenticate` uses `shell_authentication::authenticate_host`. It is the check of the login prompt, with the same retry limit. There are two differences. An account without a password counts as a refusal, because a host cannot set a first password with this request. Each refusal has the same code and text and takes one second, as a login over the network does. The retry limit keeps the count of an account and can forget the count of an invented name, so a different answer for the limit would show which accounts exist. The text asks the person to wait and to try again.
7. A member of the group `sudo` keeps the root identity of the task. For another user, the task takes the user and the primary group of this user, and never becomes root again. The variables `User` and `HOME` are those of the new identity, as with `sudo`.
8. The shell waits for the responder outside the future of the login, which is freed first. After the end, it shows the prompt again. After a stop request during the session, no prompt follows and the status is 130, as after a command (decision record 0105). The responder looks at a stop request at one place, its wait for the console: the shutdown thus does not wait for the time limit of a silent host. A session of `transfer serve` does not do this, as before. When the time limit ends the session in the middle of a line, the responder first reads the rest of this line for at most one second. If not, the prompt would take the rest of a frame as a user name, with echo on.
9. Each sign-in writes one line to the system log: the number of the user who signed in and the new state, or only that a sign-in is refused. The first account has a different text. The log can go to the same console as the answers. The line thus does not say why a sign-in is refused, and has no text that the host sent. The refusal of `CreateFirstAccount` has no line: it takes no fixed time, so a host could remove the older lines from the log with it.

## Impact on the design priorities

Measured with `tools/size_probe` (`thumbv7em-none-eabihf`, `release-embedded`).

- Flash: 6,980 bytes for the shell and the responder together. The audit line is 556 bytes of them, and the variables of the new identity are 280 bytes. With the Cargo features off, the shell grows by 72 bytes, because two callers now share the start of a program and the selection of the terminal.
- RAM: no static RAM. During a session, the future of `transfer` is 3,752 bytes, 144 bytes more than before. The future of the shell that waits for the responder is 256 bytes. The other futures of the shell do not grow by more than 8 bytes.

- CPU time: before the sign-in, the responder overwrites its line and its input after each line.
- Security and stability: a host without an account can start the responder. It can then hold the console for 60 seconds without a request, or longer when it continues to send requests. The end of an open line can add one second. Control+C ends the session. A person at the console has the same power over the prompt today.
- Maintainability: one file in each executable has the sign-in.

## Alternatives that were rejected

- The responder in the shell. The two executables would then share a crate, and a board without a responder would pay for it.
- A one-time secret between the shell and the responder. The responder gives no right to a process that starts it, so there is nothing to protect.
- An unprivileged responder that starts a root task for each check. It needs one task for each request that writes, and the task of the shell is root in any case.
- `Session` rights from `session_is_privileged`. It reads the identity of the parent task, which is root at the login prompt.

## Consequences

- A user name that contains `~XC`, or a password that starts with it, does not work at a login prompt of a board with the feature `console-management`. `CreateFirstAccount` refuses such a password.
- The login prompt refuses a user name of more than 32 bytes, also without this feature. No new account can have such a name.
- The prompt for a person still shows the retry limit with its own text. A host that types names at this prompt can see the difference between an account and an invented name, as before this decision.
- The fixed time hides a check only when the check takes less than one second. Two checks at the same time need about 1.02 s at 64 MHz.
- The retry limit is in RAM, so a restart clears its count. To open the serial port can restart some boards. A host with the cable can thus try more passwords than the limit permits.
- A board must enable `console-management` in the shell and `console_management` in the `transfer` executable, and mount this executable. If the executable is missing, the shell shows an error and the prompt again.
- The graphical login does not read frames.

## References

- [0050. Debug over the console transfer session](0050-debug-over-the-console-transfer-session.md)
- [0069. Take the file mode from the transfer host](0069-take-the-file-mode-from-the-transfer-host.md)
- [0105. Stop each shell command at one place](0105-stop-each-shell-command-at-one-place.md)
- Core decision record 0469
