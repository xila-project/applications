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

Swipe up from the bottom edge to lift the application and open the desk.
The application and the pill follow the finger. Swipe up again on the desk
to pull the overview up. The desk shows a temporary strip with one icon for
each open application. Tap an icon to switch to that application. In the
overview, tap a card to open it or swipe it up to request that its application
close. Swipe down to return to the previous panel.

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

The strip and overview cards exist only while their panel is visible. The
strip uses one icon widget per open application. The shell uses translation
and object opacity during gestures. It does not allocate an LVGL layer for a
window. Finger tracking can be disabled for slow displays with the
`TRACK_WINDOW_DURING_GESTURE` shell option.

**Scope:** The initial scanner supports one active directory directly beneath
`/applications/bundles/<id>/`. Version selection / atomic activation / rollback
and trust-aware installation remain separate future work; do not display
multiple unverified versions or assume a symlink always works on LittleFS.
A Shell shortcut never bypasses the existing POSIX-style UID/GID/mode checks.
