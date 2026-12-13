# 0050. Debug over the console transfer session

- Status: Accepted
- Date: 2026-12-13
- Source: Recorded ([Issue 494](https://github.com/xila-project/applications/issues/494))
- Crates: xila-transfer-application, xila-key-names
- Review trigger: A host client needs the user interface tree, selector clicks or diagnostics on a board ([Issue 505](https://github.com/xila-project/applications/issues/505)).

## Context

The serial console is the only link that every board has. Core decision record 0370 puts file transfer and debugging in one console protocol. It requires a separate root-owned marker and a root or `sudo` identity for debugging. A 320 by 480 RGB565 frame is 307,200 bytes, more than the RAM of the smallest boards. Core decision record 0372 captures the screen in bands.

## Decision

- `transfer serve` answers the debugging requests. There is one console reader and one login.
- The `development_debugging` Cargo feature, off by default, adds them.
- A session needs the transfer marker. Debugging also needs `/configuration/system/device_debugging_enabled`, with the same checks, and a root or `sudo` session user and parent user.
- The responder checks the debugging gates, with the transfer marker, again for each request and after each eight bands of a screenshot.
- A screenshot streams RGB565 bands of eight rows, in frames of up to 512 bytes.
- The responder handles screenshot, resolution, pointer, key and text requests only.

## Alternatives that were rejected

- Serve sessions with the debugging marker alone. Core decision record 0370 keeps the transfer marker as the gate of the session.
- Selector clicks. `Manager::click_ui` reserves a tree of 256 elements with an allocation that cannot fail. A small board can stop on it.
- The user interface tree, diagnostics and capabilities. They return JSON documents of up to 64 KiB and need a serializer.
- RGBA8888. It doubles the bytes on the serial line.

## Consequences

Debugging equals physical access to the screen and keyboard. Injected input reaches LVGL as input of the board does, so it reaches the object that has the focus: the login screen, a window of another user or a root terminal. A screenshot shows the windows of all users. A member of the `sudo` group can type into an open root terminal without a password, and the responder writes no audit log entry. This is accepted: root creates the markers, and the feature is for development.

A host finds a control on a screenshot and clicks it with coordinates. A screenshot takes about 36 seconds at 115200 baud, and the session reads no other request during it, including Control+C.

## Measurements

Flash and static RAM: `tools/size_probe` on `thumbv7em-none-eabihf`, `release-embedded` profile, Core `cc8e4a31`, 2026-12-13. The session future is the `-Zprint-type-sizes` value.

| Quantity | Feature off | Feature on |
| --- | --- | --- |
| Flash, transfer and graphics | 367,020 bytes | 389,272 bytes |
| Static RAM, transfer and graphics | 1,096 bytes | 1,104 bytes |
| Session future | 3,912 bytes | 3,992 bytes |

With the feature off, the transfer probe without graphics is identical to the build without this change. The probe with graphics differs by 4 bytes of compiler-outlined code.

The feature also makes graphics initialization reserve the input queue of Core: 512 events of 6 bytes, about 3 KB of heap. The queue exists even when no marker enables debugging.

Peak extra heap during a screenshot request on a 320 by 480 RGB565 screen, measured through the responder in a 64-bit host test: 7,133 bytes for a scene with a text area and checkboxes, and 15,287 bytes with a 200 by 90 layered object. These values are not device measurements.
