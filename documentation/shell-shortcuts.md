# Shell shortcuts: presentation metadata (experimental v1)

The graphical Shell discovers and displays each shortcut in
`/applications/bundles/<package-id>/shortcuts/`. Each
`<name>.json` descriptor supplies launcher presentation and a launch command.
Shortcuts use the existing executable permissions.

Editor/CI schema:
[`schemas/shell-shortcut.schema.json`](../schemas/shell-shortcut.schema.json)
(public `$schema` URI:
`https://raw.githubusercontent.com/xila-project/applications/main/schemas/shell-shortcut.schema.json`).

Example placed at `/applications/bundles/dev.xila.calculator/shortcuts/main.json`:

```json
{
  "$schema": "https://raw.githubusercontent.com/xila-project/applications/main/schemas/shell-shortcut.schema.json",
  "name": "Calculator",
  "command": "/applications/executables/wasm",
  "arguments": ["@bundle/executables/calculator.wasm"],
  "terminal": false,
  "icon_string": "Ca",
  "icon_color": [158, 158, 158]
}
```

With `"terminal": true`, the desk starts Terminal with the command and its
arguments. The command line Shell in Terminal runs them as they are, without
shell syntax. The window stays open after the command ends, so that the user
can read the output. With `false`, the desk starts the command itself, and its
standard output goes nowhere.

The Shell expands arguments (or commands) beginning with `@bundle/` relative
to the bundle root, and rejects `.`/`..`/empty
components and backslashes. Other arguments are passed unchanged.
The package builder includes the descriptor as an ordinary payload file. Its
SHA-256 appears in the signed package inventory. The Shell reads the
descriptor directly and skips hidden staging directories.

A shortcut of a package starts a program of its own bundle: directly, or as the
first argument of `/applications/executables/wasm` or
`/applications/executables/python_application`. The second one runs the program
of a [Python package](../executables/package/README.md#python-packages).

The desk scans for shortcuts when it opens. The next scan includes newly
installed bundles. Platforms supplies native application shortcuts in
`/configuration/shared/applications/shortcuts/`.

## File types

The optional `file_extensions` member lists the extensions of the files that
an application opens, without the period:

```json
"file_extensions": ["txt", "md"]
```

A reader compares the extension of a file name with this list and ignores the
ASCII case. It adds the path of the file as one argument after the arguments of
the shortcut. The WebAssembly runner gives to the program only the arguments
after `--`. Thus, for a shortcut of the runner without `--`, the reader adds
`--` before the path. The path is absolute, so no program reads it as an
option.

A file type gives no permission. A shortcut of a package starts only a program
of its own bundle, with or without a file type. The present WebAssembly runner
opens `/` for each program, so the program accesses the file with the
permissions of the user. A runner that limits a program to the capabilities of
its package does not open a file outside them, see
[issue 817](https://github.com/xila-project/applications/issues/817). A
shortcut that a reader cannot use is ignored.

The reader is the `xila-shell-shortcut` crate in `libraries/shell_shortcut`.
It reads the shortcuts when a caller asks and keeps no table of types. File
types need its `file-types` Cargo feature, which is off by default. With the
feature, a `file_extensions` member that is not a list of strings makes the
complete shortcut unusable. Without the feature, the reader ignores the member.

## Navigation

Swipe up from the bottom edge of an application to lift it. The window and
the pill follow the finger. Release past a quarter of the height, or flick, to
show the desk. Release earlier to return to the application. Hold the finger
still for 300 milliseconds during the lift to go to the overview instead.
A tap or a click on the pill also shows the desk.

The desk shows a strip with one icon for each open application. Tap an icon
to switch to that application. Drag up anywhere on the desk to pull the
overview of open applications up. Drag down on the overview to return to the
desk. In the overview, tap a card to open it. Drag a card up to request that
its application close: the card follows the finger and fades. If the
application stays open, the card returns. Swipe along the bottom edge to
switch applications, in an application, on the desk or in the overview.

Press Home for the desk and End for the overview. Page Down selects the
previous application in most-recently-used order. Repeated presses toggle
between the two most recent applications. Page Up cycles through all open
applications.

Use the arrow keys to select a shortcut or card. Press Enter to open it.
Delete or Backspace requests that the selected application close in the
overview. Escape returns to the previous view.

The shell keeps the first key, click or gesture until the desk acts on it, on
its next pass. It discards the ones that arrive in that time, and a discarded
gesture moves its panel, window or card back.

A focused application widget keeps Page Down and Page Up, which move the
focus inside the application. Home and End always reach the shell, so a device
with only a keypad can leave every application. One exception exists: a
focused text input keeps Home and End while the key moves the cursor. Home
moves the cursor to the start of the text and End moves it to the end. At that
position the key has no effect on the text, and the shell takes it. Press the
key twice to leave a text input. A keypad driver for a board with few buttons
must map one button to Home.

A Core modal, for example a dialog or a file browser, keeps the keypad while it
is open. The shell takes no key and does not move the keypad until the modal
closes.

See [0019. Use full-screen applications with edge navigation](decisions/0019-full-screen-shell-with-edge-gestures.md), [0056. Show the desk on a tap on the home indicator](decisions/0056-show-the-desk-on-a-tap-on-the-home-indicator.md) and [0027. Keep a way out of every application on a keypad and leave modal keys to the modal](decisions/0027-keypad-shortcuts-and-modal-ownership.md).

The pages, the strip and the cards exist only while their panel is visible,
also during a gesture. The shell moves objects and changes the opacity of the
strip and of one card. It does not allocate an LVGL layer and does not keep
snapshots. Panel tracking can be disabled for slow displays with the
`TRACK_PANELS_DURING_GESTURE` shell constant. The shell does not handle the
mouse wheel, so the wheel does not move between the panels.
