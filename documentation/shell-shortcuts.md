# Shell shortcuts: presentation metadata (experimental v1)

The graphical Shell owns app discovery and launcher presentation. It reads
**`shortcut.json` only** and does not inspect/authorize package manifests.
A shortcut is *not* the signed package manifest, a publisher identity,
a capability grant, or a proof that its executable is trustworthy.

Editor/CI schema:
[`schemas/shell-shortcut.schema.json`](../schemas/shell-shortcut.schema.json)
(public `$schema` URI:
`https://raw.githubusercontent.com/xila-project/applications/main/schemas/shell-shortcut.schema.json`).

Example placed at `/applications/bundles/xila.calculator/shortcut.json`:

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

The Shell expands arguments (or commands) beginning with `@bundle/` relative
to the directory containing this shortcut, and rejects `.`/`..`/empty
components and backslashes. Other arguments are passed unchanged.
The package builder may ship this JSON as an ordinary declared payload; its
SHA-256 must then appear in the **separate signed package manifest**.
The Shell does not read the manifest, nor does it interpret a self-declared
signature or privilege.

The desk scans for shortcuts when it opens. The next scan includes newly
installed bundles. Platforms supplies native application shortcuts in
`/configuration/shared/applications/shortcuts/`.

## Navigation

Swipe up from the bottom edge of an application to lift it. The window and
the pill follow the finger. Release past a quarter of the height, or flick, to
show the desk. Release earlier to return to the application. Hold the finger
still for 300 milliseconds during the lift to go to the overview instead.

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

A focused application widget keeps Home, End, Tab, Page Down and Page Up.
On keypad-only devices, keys cannot reach the shell while a widget has focus.
[Issue #270 tracks a dedicated shell shortcut](https://github.com/xila-project/applications/issues/270).

See [0019. Use full-screen applications with edge navigation](decisions/0019-full-screen-shell-with-edge-gestures.md).

The pages, the strip and the cards exist only while their panel is visible,
also during a gesture. The shell moves objects and changes the opacity of the
strip and of one card. It does not allocate an LVGL layer and does not keep
snapshots. Panel tracking can be disabled for slow displays with the
`TRACK_PANELS_DURING_GESTURE` shell constant. The mouse wheel does not move
between the panels yet, because the pointer input has no wheel
([Core issue #1014](https://github.com/xila-project/core/issues/1014)).

**Scope:** The initial scanner supports one active directory directly beneath
`/applications/bundles/<id>/`. Version selection / atomic activation / rollback
and trust-aware installation remain separate future work; do not display
multiple unverified versions or assume a symlink always works on LittleFS.
A Shell shortcut never bypasses the existing POSIX-style UID/GID/mode checks.
