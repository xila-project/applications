# 0096. Queue and show notifications in the graphical shell

- Status: Proposed
- Date: 2026-12-26
- Source: [Core issue 1292](https://github.com/xila-project/core/issues/1292)
- Crates: `xila-graphical-shell`
- Review trigger: A second program must show the messages, the shell needs a history, a message needs an answer, or the session lock must show an alarm.

## Context

An application cannot tell the user about an event when its window is not in front, and a packaged service has no window. A message must come from a WebAssembly guest, a native program or a service. The text is not trusted. A program must not hide the messages of the others or use the name of another program.

Each program can already open and write a device node. Core gives a device the user and the name of the program that opens it ([Core decision 0447](https://github.com/xila-project/core/blob/main/documentation/decisions/0447-give-a-device-the-program-that-opens-it.md)). The queue, the message format, the limits and the display are policy, and only the graphical shell reads the messages.

## Decision

The Cargo feature `notifications` of `xila-graphical-shell` adds the queue and the banner. It is off by default.

### Queue

The module `notification_queue` has the device `/devices/notifications`, its format and its limits.

- **Message.** One write is one message: a digit for the level, the title, a line break and the text. A title has at most 48 bytes and a text 128 bytes. The device refuses a longer message and does not cut it, so the program knows that the user does not see its complete text. It replaces each control character, each line or paragraph separator and each mark that changes the direction of the text with a space. It removes the zero width space, the word joiner and the byte order mark, so a title of only these characters is blank. The device ignores a write of only one line break, because `echo` writes the line break separately.
- **Source.** The record has the user and the program that Core gives. The name of a verified package or of a service starts with `package/`. The source belongs to the opening, so a program that inherits the descriptor posts with the name of the program that opened it.
- **Limits.** The queue has six places. One source (user and name) has at most two, and its next message replaces its oldest one. A message is verified when its user is root or a service, or when its source is a verified package. When the queue is full, a verified message replaces the oldest message that is not verified. Without such a message, and for a message that is not verified, a source that has fewer than two replaces the oldest message of a source that has two. If no source has two, it replaces the message of the same source, or the write fails with `NoSpace`. So a user with the names of many files cannot keep a service or a verified package out of the queue, and a message that is not verified never removes the newest message of another source. A write never waits.
- **Permissions.** The mode is 0622, and the owner and the group of the node are root. Each program can post. Only root can read, because a read removes the message, and the programs of a session have the same user as its shell. `/devices` is a sticky directory, so only root can remove or replace the node.

### Mount

The crate exports `mount_notifications`. A board calls it one time as root, before it starts the packaged services and the sessions. The mount of another user fails, because this user would own the node and read the messages. The shell only opens the node. This was compared with a mount by the shell at its start, in Platforms `f9ec669` on 2026-12-26:

- **A service starts before the shell.** The boards and the examples start the packaged services before the sessions. The node exists before both, so an early message waits for the shell.
- **The shell stops and starts again.** The node and the queue stay. The new shell is root until its login and opens the node again. No memory is lost.
- **A startup application replaces the graphical shell.** The node exists, because the shell starts if the application fails. While the application runs, nobody reads the messages. The queue then holds at most six.
- **A board without the graphical shell.** There is no node, and a post fails with `NotFound`. This is correct, because nobody reads the messages.
- **A program makes an entry at the path.** This is not possible, because no program runs before the mount. Later, only root can replace the node.

### Banner

The shell shows each message in a banner on the top layer of LVGL, below the status bar.

- **Opening.** The shell opens the node before the login, while it is root, and keeps the descriptor. Without the node, it starts without notifications.
- **One message.** The shell reads a message only when it can show it immediately: a user is logged in, the session is not locked, no banner is visible and the screen is on. The others stay in the queue, so its limits stay valid.
- **Login and lock.** The banner is on the top layer, above the login window and above the form of the session lock (record [0094](0094-lock-the-session-after-the-screen-turned-off.md)). While no user is logged in or the session is locked, the shell shows no banner and does not read the queue. It deletes a visible banner at the same time as it hides the session, because the text belongs to the session.
- **State.** LVGL owns the banner and its time limit. The shell keeps one pointer, which the deletion of the banner clears.
- **Source.** The first line is the package identifier. The words "Not verified" are before the name of each other program, so a long name cannot hide them. Only a service and a WebAssembly guest have a package identifier. A native program has only the name of its file, also when it is part of the firmware or of an installed package, so its messages have these words ([Core issue 1602](https://github.com/xila-project/core/issues/1602)).
- **Text.** The texts go to labels only, with one line for the source, at most two lines for the title and at most three lines for the text. A short message thus has a small banner, and a long message shows more of its text. Dots replace the end of a text that needs more lines, for example with very wide letters. The shell uses no format and no color code of LVGL.
- **Users.** The shell shows the messages of root, of the services and of the user of the session. It discards the others, because they can be private.
- **Time.** A tap closes the banner. It closes after 5 seconds. The banner of an error of a verified message closes after 60 seconds. A program that is not verified thus cannot delay the messages of the others for a longer time. It takes no keyboard focus.

## Alternatives that were rejected

- The queue in Core. It puts a message format and limits in the kernel for one reader.
- A mount by the shell at its start. A service that posts before gets `NotFound`, each new shell must replace the node, and a program that runs before the shell can use the path.
- A library crate for the queue. Only the shell uses it. A native program that posts needs only the path and the format.
- A named pipe. It mixes the bytes of the writers, has no source, and one program can fill it.
- A file in `/temporary` or a directory with one file for each message. A program can write a false name, and nothing limits the number of files.
- The removal of the oldest message of the full queue, without a condition. A program with several names could then remove all the messages of the others.
- A read right for the user of the session. Each program of this user could then read and remove the messages of the others.
- A right in the manifest of a package. It needs a new field, and the limit of each source already protects the others.
- A `modal_dialog` in place of the banner. It stops the work in the application in front, and a program could open one after the other.
- A task that waits for a message. Its future uses memory all the time. The shell already has a loop of 50 ms.
- The name of the shortcut in place of the package identifier. A user can write a shortcut with any name.

## Impact on the design priorities

The size probe of the repository gave the flash memory and the static RAM on 2026-12-28, for `thumbv7em-none-eabihf` with the `release-embedded` profile, with a temporary call of `mount_notifications` as on a board. The heap sizes are calculated from the types for a 32-bit target, without the overhead of the allocator. They are not measured.

- RAM: none with the feature off. The queue, the mount and the banner add 64 bytes of static RAM. A message uses at most 289 bytes and the full queue at most 1,734 bytes. Each opening of a program uses at most 119 bytes. Without a visible banner, the shell keeps the open descriptor and one pointer in one block of approximately 100 bytes. A visible banner uses four LVGL objects and their styles, approximately 1 KB.
- Flash memory: 10,284 bytes for the queue, the mount and the banner, with `xila/device_opener` and `xila/screen_idle`. The figure includes the code of these two Core features. No code with the feature off.
- CPU time: one lock and one read of an empty queue in each pass of the shell. A write compares at most six records in a critical section, and at most 15 pairs of records when the queue is full. A verified message in a full queue also reads the origin of at most six records.
- Security: a message cannot imitate a package, and cannot take the focus or the keypad. Each user can post, so a program can show up to two messages at a time without a grant.

## Limits

- A board that enables the feature must mount the node before it starts a program. If it does not, a program can make a file at the path, and the shell reads false messages from it.
- A read removes the message before the shell shows it. A shell that stops at this time loses this one message.
- A program that ended leaves its messages in the queue.
- In a full queue, a verified message can remove the only message of a program that is not verified. The user does not see it.
- The banner covers the top of the application in front.
- A program can post again after its banner closed, so its messages can appear one after the other. The banner shows the source, and the user can stop the program.
- If the screen turns off while a banner is visible, the message can close before the user sees it.
- Two graphical shells would share one queue, and each message would go to only one of them.
- A message whose banner is visible when the session locks does not appear again. The messages in the queue appear after the unlock.
- An alarm does not appear on a locked screen. This is a later decision.
- The queue does not start a program at a given time. A closed Clock still has no alarm.
