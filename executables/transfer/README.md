# Console file transfer

The `console_management` Cargo feature builds the `transfer` executable.
It is off by default. A board must enable the feature and mount
`TransferExecutable` at `/applications/executables/transfer` to offer the
command.

The responder uses version 5 of the Xila console protocol and advertises the
file transfer service. A session starts in one of two ways:

- A user logs in and runs `transfer serve`. The session has the identity of this
  user, and ends after 60 seconds without a request. The shutdown of the device
  and a stop request to its task also end it, after the request in progress. An
  upload in progress then leaves no temporary file.
- A host sends `Hello` at a login prompt, and the login shell starts the
  responder. The host then signs in with frames, see [Sign-in](#sign-in). The
  shell must have its Cargo feature `console-management`.

Run `sudo transfer enable` on the device to allow sessions. The command creates
`/configuration/system/device_transfer_enabled`. This marker must be a regular
file owned by root, with no group or other write permission. Its parent
directories must belong to root and allow writes only by root or the root
group. A fresh image has no marker. Run `sudo transfer disable` to block new
sessions or `transfer status` to check the current setting.

## Requests

Each request has a number, and the answer repeats it. The host sends a request
again with the same number when it does not get the answer. The responder then
does not repeat the operation: it sends the last frame of its answer again. It
keeps only this frame and its number, in the line buffer that it already has.
The answers to `Read`, `List` and `Describe` have more than one frame. When one
of them is lost, the host sends the request with a new number. `Hello` starts a
new count and does not close an open upload. A frame with damage gets no
answer. A request that the responder does not know gets `InvalidRequest`.

`Describe` gives these values. A value that the firmware does not have is left
out.

| Value | Source |
|---|---|
| Board | The `XILA_BOARD` environment variable of the build |
| Version, commit and build date | `xila::about` |
| Target | The Rust target of the build |
| Flash layout | The `XILA_FLASH_LAYOUT` environment variable of the build |
| Language | The `EMBEDDED_I18N_LOCALE` environment variable of the build, or `en` |
| Number of the storage formats | `xila_version::STORAGE_FORMAT`. It belongs to the firmware and not to the volume |
| Name of the user of the session, in the states `Unprivileged` and `Privileged` | The user of the task. A member of the group `sudo` who signed in with frames has a session of `root` |
| Size and free space of the system volume | The file system, with the `volume_statistics` Cargo feature |

The `volume_statistics` Cargo feature is off by default. It enables the feature
of the same name in Core. Each `Describe` then counts the used blocks of the
system volume, and all tasks wait during the count: 26 to 70 milliseconds on
flash memory (calculated in decision record 0418 of Core).

## Sign-in

Before the sign-in, a session has no right. It gives an answer to `Hello`,
`Describe` without the user and the volume, `Authenticate`,
`CreateFirstAccount` and `End`, and refuses each other request.

| State | Permitted requests |
|---|---|
| `AccountRequired`, `SignInRequired` | `Hello`, `Describe`, `Authenticate`, `CreateFirstAccount`, `End` |
| `Disabled` (no marker file) | `Hello`, `Describe` without the user and the volume, `Enable`, `End` |
| `Unprivileged` | All except the sign-in requests. Write, remove and run are refused. |
| `Privileged` | All except the sign-in requests |

- `Authenticate` uses the password check and the retry limit of the login in the
  shell. Each refusal has the same text and takes one second, also after too many
  attempts. An account without a password cannot sign in: set the password at the
  login prompt first. Each `Authenticate` writes one line to the system log: the
  number of the user and the new state, or only that the sign-in is refused.
- `CreateFirstAccount` works only when the board has no account. The new account
  is a member of the group `sudo`, and the session is signed in with it. Only a
  success writes a line to the system log. An invalid name, or a password that
  is empty or not readable for the login prompt, gets `InvalidRequest`.
- A member of the group `sudo` has a session of root, as with
  `sudo transfer serve`. Another user has a session with their own identity.
- `Enable` creates the marker file. Only a member of the group `sudo` can do
  this.
- The locked state ends after 60 seconds without a request. A signed-in session
  ends after 10 seconds, because the board does not see that a person removed
  the cable. A host sends `Hello` to keep it open.
- Control+C ends the session, and the login prompt comes back. The shutdown of
  the device ends the session after the request in progress. No prompt follows,
  and the shell returns 130. `stop SHELL` signals only the task of the shell,
  which waits for the end of the session, shows no prompt and returns 130.

## Permissions and uploads

The device uses the logged-in user's file system permissions. Write, remove
and run also require both the responder task and the invoking task to be root
or members of the `sudo` group. Use absolute device paths for file operations.
The run command also accepts a name from `/applications/executables`.

A program that `xila device run` starts has the null device as input, and one
pipe of 512 bytes for its output and its error output. The responder sends the
bytes of the pipe in frames with the number of the request, and then the exit
status and the number of these bytes. The host can thus separate the output from
the log, and detect a gap in the output. The program does not
get the console as input. A program of root, and thus each program that `run`
starts after a sign-in, can still open it. Each program can also open the output
of the console and write false frames. The program is not at a terminal. When it
ends, the session does not wait for a background task that has the pipe open, and
the next write of this task fails.

During `xila device pull`, the responder checks for Control+C between data
frames. When it sees Control+C, it closes the source file and returns control
to the shell. The host discards the incomplete download. During a directory
list, the responder checks before each entry and stops in the same way.

With the optional `terminal-interrupt` Cargo feature, Control+C also stops a
program that `xila device run` started. The console gives the interrupt to the
program and to the responder. The responder sends the exit status of the
program and ends the session. The board must also enable `terminal-interrupt`
in its console driver and in the shell. Interrupts are cooperative: a program
that does not check for them, or that selects raw input, continues to run and
keeps the console. Without the feature, Control+C has no effect until the
program exits.

The responder reserves the `.transfer` suffix for staging. It writes each
upload to an exclusive temporary file in the destination directory. Before the
first data, it sets the permission bits of the temporary file. It uses the bits
of the host, at most `0o777`. Without them, it keeps the bits of an existing
file and uses `0o644` for a new file. It never sets the set-user-identifier,
set-group-identifier or sticky bit. If it cannot set the bits, it refuses the
upload and removes the temporary file. After the size and SHA-256 digest checks
pass, Core replaces the destination in one rename. When root replaces the file
of another user, the responder keeps the owner. Every directory of the path
must then belong to root and allow writes only by root or the root group,
without a symbolic link. The responder refuses the upload before the data when
this is not true.

If a reset leaves a staging entry behind, the responder refuses the next upload
to that path. Verify that no session is writing to that destination. Remove the
entry with `xila device remove /path/to/file.transfer`, then retry the upload.
The session must have all rights. If another session is writing to the entry, its
upload fails at the end with `NotFound` and does not change the destination. A
new upload to the same path can start before this end, and it succeeds.

The responder compares the inode of its file with the inode of the name, and then
renames or removes the name. These are two steps. If another session replaces
the entry between them, the older upload can remove the new entry, or put the
new file in place when that file is already complete and checked. On LittleFS, an
incomplete file is not put in place, unless the storage also has an error between
the two steps. When the older upload puts the new file in place, it reports
success and the newer one gets `NotFound`.

`xila device push` sends the bits of the local file only for a new destination,
or with `--mode`. An existing file therefore keeps its bits, and a program that
you pull and push back stays executable.

See [decision record 0031](../../documentation/decisions/0031-recover-interrupted-device-transfers.md)
for the recovery policy and
[decision record 0069](../../documentation/decisions/0069-take-the-file-mode-from-the-transfer-host.md)
for the permission bits, and
[decision record 0104](../../documentation/decisions/0104-sign-in-at-the-login-prompt-with-frames.md)
for the sign-in.

## Console debugging

The `development_debugging` Cargo feature adds screen capture and input
injection to the transfer session. It is off by default and enables
`console_management`. The board must use a screen that Core can capture.

**Debugging equals physical access to the screen and keyboard.** Injected input
reaches the object that has the focus, whatever its user: the login screen, a
window of another user or a root terminal. A screenshot shows the windows of
all users. A member of the `sudo` group can therefore type into an open root
terminal without a password, and the responder writes no audit log entry.
Enable debugging on a development device only.

A session advertises the debugging service only when all of these are true.
The responder checks them again for each debugging request and after each
eight bands of a screenshot.

- `/configuration/system/device_debugging_enabled` passes the checks of the
  transfer marker. Run `sudo transfer enable debugging` to create it, and
  `sudo transfer disable debugging` to remove it.
- The responder task and the invoking task are root or members of the `sudo`
  group.
- The transfer marker passes its checks. Without it, no session starts.
  `sudo transfer disable` also stops the debugging requests of an open session.

A screenshot streams RGB565 pixels in row order, in frames of up to 512 bytes.
The responder renders eight rows at a time and never holds a full frame. The
screen can change between two bands. At 115200 baud, a 320 by 480 screen takes
about 36 seconds.

A console write has no time limit, the same as for a file read. If the host
stops reading and the console blocks, the session stays in the write until the
host reads again. The idle timeout and the marker checks do not end it.

The feature adds about 22 KB of flash memory and about 3 KB of heap for the
input queue, which graphics reserves at start. A screenshot needs about 7 KB
to 15 KB of extra heap (measured on a 64-bit host).

The responder handles these requests: screenshot, resolution, pointer move,
pointer button, pointer click, key, key press and text. A text reply gives
`queued_bytes`: the input queue can accept a prefix of the text only. The
diagnostics, capabilities, user interface tree and selector click requests
fail with `InvalidRequest`.

See [decision record 0050](../../documentation/decisions/0050-debug-over-the-console-transfer-session.md).
