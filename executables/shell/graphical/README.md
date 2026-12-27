# Graphical Shell

When the device has no account, the login screen asks for a user name, a
password, and a password confirmation. Select **Create account** to create the
first account. The Shell starts the session after the account is created.

Devices seeded with an account without a password keep the first-password form
until the account receives a password.

Each of these forms accepts a new password of fewer than 8 characters. While
the password is shorter, the form shows a warning. The normal login shows no
warning.

## Application failures

Enable the `application-failures` Cargo feature to show errors from desk
shortcuts. The feature is off by default. A failed launch opens a dialog.
If an application exits with a nonzero status, the dialog shows its name,
the end of its standard error (at most 256 bytes) and, on the last line,
the exit status (a positive number, like the command line shell). The
dialog opens at its end. Scroll up to read the earlier output. The scroll
depends on the object tree of the Core modal dialog. A test in
`src/desk/failures.rs` fails if a change in that tree hides the end of
the message.
A successful exit discards the captured text. Standard output still goes
to the null device.

Each launch uses a separate ring buffer. If the shell cannot open the
capture device, the application can still run. The dialog then shows
only the name and exit status.

## First boot assistant

With the `first-boot-assistant` Cargo feature, the Shell opens an assistant for
Wi-Fi and the time zone at the login of an account in the `sudo` group, until
the user closes the assistant once. The first account is in that group. The session
starts when the assistant closes. See the
[Settings README](../../settings/README.md#first-boot-assistant).

## Session lock

With the `session-lock` Cargo feature, the Shell can lock the session when the
screen turns off because nobody used it. The feature is off by default. Each user
selects the lock in Settings, and it is off until then. See the
[Settings README](../../settings/README.md#session-lock).

While the session is locked, the applications run but they are not visible and
get no input. The screen shows the status bar and a form. The password of the
account that started the session opens it. Wrong passwords count in the retry
limit of the login. If the password was removed after the user selected the
lock, **Unlock** opens the session without a password.

A screen without brightness control never turns off, so it never locks. The
serial console is a separate session, and the lock does not cover it. Log out of
the console, or prevent physical access to the port.

## Design decisions

- [0034. Release the graphics lock before an await that can suspend](../../../documentation/decisions/0034-release-the-graphics-lock-before-a-suspension.md)
- [0052. Run a first boot assistant after the first account](../../../documentation/decisions/0052-run-a-first-boot-assistant-after-the-first-account.md)
- [0053. Report application failures on the desk](../../../documentation/decisions/0053-report-application-failures-on-the-desk.md)
- [0056. Show the desk on a tap on the home indicator](../../../documentation/decisions/0056-show-the-desk-on-a-tap-on-the-home-indicator.md)
- [0076. Keep rare graphical shell steps in blocks of their own](../../../documentation/decisions/0076-keep-rare-graphical-shell-steps-in-blocks-of-their-own.md)
- [0094. Lock the session after the screen turned off](../../../documentation/decisions/0094-lock-the-session-after-the-screen-turned-off.md)
