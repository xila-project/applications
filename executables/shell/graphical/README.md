# Graphical Shell

When the device has no account, the login screen asks for a user name, a
password, and a password confirmation. Select **Create account** to create the
first account. The Shell starts the session after the account is created.

Devices seeded with an account without a password keep the first-password form
until the account receives a password.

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

## Notifications

The `notifications` Cargo feature adds the queue `/devices/notifications`. The
Shell shows its messages in a banner below the status bar. The feature is off by
default. A board that enables it must also call
`graphical_shell::mount_notifications` one time as root, before it starts the
services and the sessions. Each program and each service can then post a message for
the user:

```sh
echo "2Rain in one hour" > /devices/notifications
```

The first digit is the level: 1 for an error, 2 for a warning and 3 for an
information. The title follows, with at most 48 bytes. An optional text of at most
128 bytes can follow after a line break.
Only root can read the queue. It has six messages, with at most two for each
program. The kernel adds the user and the program, so a program cannot use the name
of a verified package. When the queue is full, a message of root, of a service or of
a verified package replaces the oldest message that has none of these origins.

The messages wait in the queue until the Shell reads them, also when the Shell starts
again. A board without the feature has no node: a program that posts gets the error
`NotFound`.

The banner shows the package identifier of the source, the title and at most two
lines of text. The banner closes after a tap or after 5 seconds. An error of root, of
a service or of a verified package stays for at most 60 seconds.

**Not verified** before the source means that the kernel does not know the package of
the program. Only a service and a WebAssembly application have a package identifier.
Each native program shows these words with the name of its file, also a program of the
firmware or of an installed package
([Core issue 1602](https://github.com/xila-project/core/issues/1602)). A user can give
such a program any name.

- The Shell shows the messages of the system, of the services and of the user of the
  session. It discards the messages of the other users.
- The messages wait in the queue before the login, while the session is locked, while
  a banner is visible and while the screen is off. The queue has a limit, so a program
  can lose its older message.
- A message whose banner is visible when the session locks does not appear again.
- The Shell keeps no history of the messages.

## Design decisions

- [0034. Release the graphics lock before an await that can suspend](../../../documentation/decisions/0034-release-the-graphics-lock-before-a-suspension.md)
- [0052. Run a first boot assistant after the first account](../../../documentation/decisions/0052-run-a-first-boot-assistant-after-the-first-account.md)
- [0053. Report application failures on the desk](../../../documentation/decisions/0053-report-application-failures-on-the-desk.md)
- [0056. Show the desk on a tap on the home indicator](../../../documentation/decisions/0056-show-the-desk-on-a-tap-on-the-home-indicator.md)
- [0076. Keep rare graphical shell steps in blocks of their own](../../../documentation/decisions/0076-keep-rare-graphical-shell-steps-in-blocks-of-their-own.md)
- [0094. Lock the session after the screen turned off](../../../documentation/decisions/0094-lock-the-session-after-the-screen-turned-off.md)
- [0096. Queue and show notifications in the graphical shell](../../../documentation/decisions/0096-queue-and-show-notifications-in-the-graphical-shell.md)
