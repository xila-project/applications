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

Swipe up from the bottom edge to open the desk. Swipe farther or pause for
300 milliseconds to open the overview. Swipe along the edge to switch
applications. In the overview, tap a card to open it or swipe it up to
request that its application close.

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

**Scope:** The initial scanner supports one active directory directly beneath
`/applications/bundles/<id>/`. Version selection / atomic activation / rollback
and trust-aware installation remain separate future work; do not display
multiple unverified versions or assume a symlink always works on LittleFS.
A Shell shortcut never bypasses the existing POSIX-style UID/GID/mode checks.
