# 0055. Show the desk on a tap on the home indicator

- Status: Proposed
- Date: 2026-12-22
- Source: [Issue 576](https://github.com/xila-project/applications/issues/576)
- Crates: `xila-graphical-shell`
- Review trigger: Users open the desk by accident, or an application gets the area of the home indicator back.

## Context

[0019](0019-full-screen-shell-with-edge-gestures.md) gives one pointer gesture
from an application to the desk: a lift from the bottom edge. The gesture works
with a mouse, but a release before a quarter of the height returns to the
application. A new user of the browser demonstration clicked the pill, then
dragged it 180 and 165 pixels in a window that needs 188 pixels. The user
stayed in the application.

Since [0054](0054-lay-out-applications-for-compact-displays.md), an application
window ends above the home indicator. A tap in that area did nothing.

## Decision

A tap or a click on the home indicator shows the desk, like the Home key. This
adds to 0019. The lift, the hold and the sideways gesture do not change.

The press starts below the application window and between the left and the right
end of the pill. The pointer moves less than 8 design pixels before the
release. The press must reach the parent of the desk. A dialog, a keyboard or a
window that covers the area takes the press, and the shell does nothing.

## Impact on the design priorities

- RAM. The gesture state holds one more boolean. No object, timer or callback is added. Static RAM does not change.
- Flash memory. The change adds one function, one comparison in the press handler and one in the release handler. The size probe of the shell for `thumbv7em-none-eabihf` grew from 460,572 to 460,652 bytes: 80 bytes.
- CPU time. A press in the bottom edge band of an application reads the coordinates of the pill once.
- Security and stability. An application loses no input, because its window ends above the area.
- Maintainability. The tap uses the existing gesture and the existing desk action.

## Alternatives that were rejected

- The full width of the bottom edge as the target. A tap that misses a control at the bottom of an application would leave the application.
- A labelled button. It takes space from each application on each display.
- A shorter lift. It makes an accidental lift more likely and does not help a user who clicks.

## Consequences

The target is as high as the home indicator area: 13 design pixels. It is small
for a finger, so the lift stays the main touch gesture.

## References

- [Shell shortcuts and navigation](../shell-shortcuts.md)
