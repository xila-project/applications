# 0019. Use full-screen applications with edge navigation

- Status: Accepted
- Date: 2026-11-29
- Source: Recorded (https://github.com/xila-project/applications/pull/267)
- Crates: xila-graphical-shell
- Review trigger: the overview exceeds the memory budget of a supported target, or a supported device cannot perform a shell action with its inputs

## Context

Small displays have little space for window controls. Devices with 256 KiB of RAM also have little space for cached images. The graphical shell needs to support touch, mouse and keyboard input.

## Decision

Give the active application all the space below the status bar. Put installed shortcuts on a paged desk. Use one vertical gesture axis for the application, desk and overview panels: a swipe up goes one level deeper, a swipe down comes back. Every panel follows the finger. Only the position and the opacity of objects change. The shell scales no object and keeps no snapshot.

- A bottom edge swipe lifts the application window over the full height. A release past a quarter of the height, or an upward flick, slides the window out in 150 milliseconds and shows the desk. A shorter release slides it back. A finger that holds still for 300 milliseconds after 12 % of the height raises the overview by 22 % behind the window. The release then opens the overview.
- The desk shows the shortcut pages and a strip with one icon for each open application. A vertical drag anywhere on the desk pulls the overview up. The desk moves at 35 % of the finger speed and the strip fades. A release past 30 % of the height, or a flick, changes the panel. A vertical drag down on the overview returns to the desk. Horizontal drags stay with the page and card carousels.
- A card follows the finger up over the full height and fades with the distance: its opacity falls by 1 % for each 2.6 pixels, down to the minimum of 15 % at about 221 pixels. A release past 70 pixels, or half the card height on small displays, slides the card out and sends the close request. If the window is still open 800 milliseconds later, the card slides back.
- One pill marks the handle. It rests at the bottom of the application, docks in the strip on the desk and rides on the overview header. A line marks the bottom edge of the window during a lift.
- A sideways gesture that starts and ends in the bottom 12 pixels switches applications. It works in an application, on the desk and in the overview.
- Shell sizes use design pixels of a display at the default density of 130 dots per inch, the density of the approved mockup at 480 by 320 pixels. The desk grid uses the old drawer spacing: 88 pixel tiles, 48 pixel icons, an 8 pixel gap and centered whole columns. The strip is hidden when it leaves no space for one row of tiles. When the smaller side of the display is under 300 design pixels, the desk uses compact tiles: 32 pixel icons, a 4 pixel gap and columns of at least 48 pixels that share the width. A 160 by 120 pixel display then shows 3 tiles on each page, and a 240 by 240 pixel display shows 12.
- The desk logo is centered in the free area under the last row of the visible page and never crosses a tile. The shell hides it during a page scroll and places it again when the scroll ends. When the free area is smaller than the smallest logo, for example on a full page, the shell deletes the logo, so it uses no memory.

Show each open window as a card with its icon, application name and title when available. An application can register its existing title label. Opening a card activates its window. Closing a card sends the normal close request.

## Impact on the design priorities

- RAM. The first card design added 1,392 to 1,408 bytes per card on a 32-bit ESP32-S3 emulator. The current design uses one widget for each icon. The shell releases the cards when the overview closes. The standard emulator boot uses 51,560 bytes both before and after the change. Its boot check uses the serial shell.
- RAM. The shell creates the desk pages and the strip icons only while the desk is visible, also behind a lifted window. It deletes them when an application is in front, so the strip costs 0 bytes inside an application. It creates the cards only while the overview panel is visible, also during a pull. On the 32-bit ESP32-S3 emulator, with a 160 by 120 pixel display and the LVGL heap monitor: each strip icon uses 616 to 688 bytes, each card uses 1,144 to 1,152 bytes, and the persistent navigation objects (the desk and overview panels, the overview title, the pill, the edge line, the dots and the carousels) use 3,104 to 3,112 bytes. Three create and delete cycles in one boot end at the same heap use, so the objects do not leak.
- RAM and CPU time. The desk pages are released while an application is in front. With `TRACK_PANELS_DURING_GESTURE` set to true, the default, the desk becomes visible as soon as a lift is claimed. With it set to false, the desk becomes visible only at the release. The shell loop, which runs every 50 milliseconds, then reads the shortcut files and builds the pages. During a fast flick the desk can be empty for this time. Keeping the pages while an application is in front would remove the delay but would keep one button, icon and label for each shortcut in RAM.
- Flash memory. The WT32-SC01 Plus firmware grew from 3,869,824 to 3,878,512 bytes with the first full-screen design (pull request #267). The flash change of the finger-tracked navigation was not measured.
- CPU time. Finger tracking samples at the display refresh period (`LV_DEF_REFR_PERIOD`, 33 milliseconds), never faster. Each sample that moves the window or the overview redraws the full screen. The 150 millisecond slides of a release have the same cost. `TRACK_PANELS_DURING_GESTURE` set to false keeps the window and the overview still until the release, for displays that cannot redraw the full screen at the refresh period. Only the pill and the cards then follow the finger. No supported target sets it today. Set it for a target where one full-screen frame takes longer than the refresh period, after a measurement on the device. Card fades use the `opa` style of one card: LVGL allocates no layer. The shell runs no animation when idle. The full-screen frame time during a lift was not measured: the ESP32-S3 emulator does not model the timing of the chip, and no device was available.
- Security and stability. In an application, a gesture can take a press only after an upward or sideways movement that starts in the bottom edge band. A close request lets the application finish or refuse. Each application keeps ownership of its window.
- Maintainability. The shell uses the existing window stack for activation order. The desk replaces the dock and the separate drawer.

## Alternatives that were rejected

- Window thumbnails. An uncompressed 480 by 320 pixel image with 16-bit color needs 307,200 bytes.
- A permanent dock and window controls. They reduce the space available to the application.

## Consequences

Home opens the desk. End opens the overview. The panels slide for 150 milliseconds. Page Down and Page Up switch applications. In the overview, Delete and Backspace send a close request for the selected window. The arrow keys move focus. Enter opens the selection. Escape returns to the previous panel.

The mouse wheel cannot move between the desk and the overview yet: the pointer input has no wheel ([Core issue #1014](https://github.com/xila-project/core/issues/1014), [Platforms issue #306](https://github.com/xila-project/platforms/issues/306)). Mouse users drag with the button pressed, as with a finger.

A focused application widget keeps Home, End, Tab, Page Down and Page Up. On keypad-only devices, keys cannot reach the shell while a widget has focus. [Issue #270 tracks a dedicated shell shortcut](https://github.com/xila-project/applications/issues/270).

## References

- [Shell shortcuts and navigation](../shell-shortcuts.md)
- [Window names and titles](https://github.com/xila-project/core/pull/971)
