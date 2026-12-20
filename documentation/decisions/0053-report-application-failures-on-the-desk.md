# 0053. Report application failures on the desk

- Status: Proposed
- Date: 2026-12-18
- Source: [Issue 533](https://github.com/xila-project/applications/issues/533)
- Crate: xila-graphical-shell
- Review trigger: Core provides a file that captures a bounded stream without a device node.

## Context

The desk connected all three standard streams to the null device. It dropped
the task handle after launch. A failed application could exit before it
opened a window, with no explanation on the screen.

## Decision

The optional `application-failures` feature gives each launch a separate
256-byte ring for standard error. The desk keeps the reader and the task
handle. The application and its descendants get weak references to the ring.
Their writes discard the oldest bytes. After the desk releases the reader,
writes still succeed and discard the data.

The first launch mounts a stateless character device at
`/devices/desk_standard_error`. Each open has a private context. The desk
refuses a final symbolic link and checks the capture command on the open
file before it gives the writer to the application. If capture fails, the
desk uses the null device and still checks the exit status.

The desk checks for completed tasks on each pass through its existing loop.
It reads the result outside the graphics lock and shows the exit code as a
positive number, like the command line shell. It discards the ring on
success and queues failures for one modal dialog at a time. It replaces
invalid UTF-8 with question marks and removes null characters before it
displays text.

The ring holds 256 bytes, about what the dialog shows. A larger ring costs
heap for each running application, and again for each copy of its text when
the application fails. The desk reads the ring into the buffer that becomes
the dialog message, so only that buffer and the LVGL label hold the text.

The dialog shows the captured tail, then the exit status. The desk removes
final newlines and scrolls the dialog content to its end. The newest output
and the exit status are then visible on a small display, also for a user who
has only a keypad and cannot scroll. The desk does not count lines or bytes,
because the number of wrapped lines depends on the display and the font.
To scroll, the desk relies on the object tree of the Core modal dialog. A
test on two display sizes fails if that tree changes.

## Alternatives

A full pipe can block a synchronous writer on the executor that must also
drain the pipe. A nonblocking pipe loses the most recent bytes when full.
The system log alone gives the user no explanation on the desk.

## Consequences

The feature is off by default. Standard input and output still use the null
device. Opening terminal shortcuts in Terminal remains separate work in
[issue 544](https://github.com/xila-project/applications/issues/544).
