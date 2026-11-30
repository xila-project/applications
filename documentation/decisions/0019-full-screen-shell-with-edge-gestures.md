# 0019. Use full-screen applications with edge navigation

- Status: Accepted
- Date: 2026-11-29
- Source: Recorded (https://github.com/xila-project/applications/pull/267)
- Crates: xila-graphical-shell
- Review trigger: the overview exceeds the memory budget of a supported target, or a supported device cannot perform a shell action with its inputs

## Context

Small displays have little space for window controls. Devices with 256 KiB of RAM also have little space for cached images. The graphical shell needs to support touch, mouse and keyboard input.

## Decision

Give the active application all the space below the status bar. Put installed shortcuts on a paged desk. Use one vertical gesture axis for the application, desk and overview panels. The application and the bottom pill follow a bottom edge swipe. The desk has a temporary strip of open application icons. A further swipe pulls the overview up from the strip. A sideways gesture starts and ends in the bottom 12 density-independent pixels.

Show each open window as a card with its icon, application name and title when available. An application can register its existing title label. Opening a card activates its window. Closing a card sends the normal close request.

## Impact on the design priorities

- RAM. The first card design added 1,392 to 1,408 bytes per card on a 32-bit ESP32-S3 emulator. The current design uses one widget for each icon. The shell releases the cards when the overview closes. The standard emulator boot uses 51,560 bytes both before and after the change. Its boot check uses the serial shell.
- RAM. The shell creates strip icons only while the desk is visible and deletes them when an application is in front. The overview cards use the same lazy lifetime. The 32-bit strip icon cost must be measured on the target emulator before release.
- Flash memory. The WT32-SC01 Plus firmware grew from 3,869,824 to 3,878,512 bytes.
- CPU time. Finger tracking samples at the 16 millisecond display refresh period and invalidates the full screen. It can be disabled with `TRACK_WINDOW_DURING_GESTURE` on slow displays. The shell moves objects for 150 milliseconds when it switches panels. It runs no animation when idle. CPU time was not measured.
- Security and stability. A gesture can take a press only after movement in the bottom edge band or on an overview card. A close request lets the application finish or refuse. Each application keeps ownership of its window.
- Maintainability. The shell uses the existing window stack for activation order. The desk replaces the dock and the separate drawer.

## Alternatives that were rejected

- Window thumbnails. An uncompressed 480 by 320 pixel image with 16-bit color needs 307,200 bytes.
- A permanent dock and window controls. They reduce the space available to the application.

## Consequences

Home opens the desk. End opens the overview. Page Down and Page Up switch applications. In the overview, Delete and Backspace send a close request for the selected window. The arrow keys move focus. Enter opens the selection. Escape returns to the previous panel.

A focused application widget keeps Home, End, Tab, Page Down and Page Up. On keypad-only devices, keys cannot reach the shell while a widget has focus. [Issue #270 tracks a dedicated shell shortcut](https://github.com/xila-project/applications/issues/270).

## References

- [Shell shortcuts and navigation](../shell-shortcuts.md)
- [Window names and titles](https://github.com/xila-project/core/pull/971)
