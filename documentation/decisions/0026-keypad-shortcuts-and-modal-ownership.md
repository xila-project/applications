# 0026. Keep a way out of every application on a keypad and leave modal keys to the modal

- Status: Accepted
- Date: 2026-12-06
- Source: Recorded ([issue 270](https://github.com/xila-project/applications/issues/270) and [issue 343](https://github.com/xila-project/applications/issues/343))
- Crates: xila-graphical-shell
- Review trigger: Core adds modifier state to `Key`, an encoder-only board becomes a supported target, or an application needs Home and End at the start or the end of its text

## Context

[0019](0019-full-screen-shell-with-edge-gestures.md) lets a focused application widget keep Home, End, Tab, Page Down and Page Up. A device with a keypad and no touch screen or mouse then has no way to leave most applications, because most applications have a focused widget. `graphics::input::Key` carries no modifier state, so the shell cannot use a combination such as Super and a letter.

LVGL sends the key event of an input device before it reads the group of the device. The shell used to take Escape, Enter and the arrow keys on the desk without a check of the group. It cleared the group of the device, so a Core modal that held the keypad over the desk lost its keys. The shell also moved the keypad to the current view whenever the window stack changed, and so took the keypad from the modal.

## Decision

Reserve Home and End for the shell, with one exception. An application keeps the key only while a visible text input has the focus and the key still moves its cursor. Home moves the cursor to the start of the text and End moves it to the end. When the cursor is already there, the key has no effect on the application, and the shell takes it. Home then shows the desk and End shows the overview. A user in a text input presses the key twice. Page Down and Page Up keep their use: they move the focus inside the application while a widget of that application has the focus.

Leave the keypad to a Core modal. The shell takes a key and moves the keypad only when the group of the device is the group of the shell views or the default group of the applications. Any other group belongs to a modal, for example a dialog or a file browser. The shell takes no key from such a group and does not assign another group to the device.

Check the keypad in the shell loop on every pass, not only after an action. When a modal closes, it restores the group that the device had when the modal opened. That group can be older than the current view. The next pass of the loop moves the keypad to the group of the current view. A keypad without a group is also moved to the current view. This happens when the shell took a key for a shortcut and when a modal closes in a nested order (Core issue 1060).

## Impact on the design priorities

- RAM. The shell stores one pointer to its group in the panel state: 4 bytes on a 32-bit target. No object or allocation is added.
- Flash memory. The change adds one function with a cursor comparison and one group comparison to the key handler. It was not measured.
- CPU time. The shell loop already takes the graphics lock every 50 milliseconds. It now also walks the input device list, which has one to three entries, and compares one pointer for each keypad.
- Security and stability. The shell no longer clears a group that it does not own. A modal keeps its dismiss key. The shell never dereferences the group pointer that it keeps for the comparison.
- Maintainability. No change in Core, in Platforms or in the keypad drivers is necessary. The rule has no hardware case.

## Alternatives that were rejected

- A modifier state in `Key`. It changes Core, every keypad driver in Platforms and the test injection. A keypad with a few buttons cannot form a combination anyway.
- A long press of Escape. It needs timing code in the shell, and a user cannot discover it.
- Claim Home and End always, also in text inputs. A text field loses its start and end of line key. The decision keeps both keys in a text input while they have an effect.
- Ask Core for a modal query. It adds an interface for a decision that the shell takes from the group of the device.

## Consequences

Home shows the desk from every application whose focused widget is not a text input, and from a text input after the cursor reaches the start of the text. End shows the overview in the same way. Escape on the desk or the overview returns to the application. A keypad driver for a board with few buttons maps one button to Home.

The Terminal sends Home and End to the running program. An empty command line has its cursor at the start and at the end, so the shell takes both keys there, and a program in the Terminal does not receive them.

An encoder-only board still cannot navigate. Core assigns the default group to keypads only. An encoder reaches no group, and the shell assigns no group to an encoder. No Platforms driver for an encoder exists today.

## References

- [Shell shortcuts and navigation](../shell-shortcuts.md)
- [Core issue 1060: nested modal teardown can leave an input device without a group](https://github.com/xila-project/core/issues/1060)
