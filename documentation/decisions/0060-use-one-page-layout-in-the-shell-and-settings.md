# 0060. Use one page layout in the shell and Settings

- Status: Proposed
- Date: 2026-12-23
- Source: [core#1399](https://github.com/xila-project/core/issues/1399)
- Crates: `xila-graphical-shell`, `xila-settings`
- Review trigger: A display class for which one margin and one grid formula do not fit, or an image icon format that a board with little flash memory can hold.

## Context

The shell used its own scale with a base of 130 dots per inch. The theme uses
160. A control and the space around it therefore had different scales. One
Settings screen had left edges at 4, 8, 9 and 12 pixels. An application did not
show its name. The status bar showed a battery on boards that have none. The
home screen had one set of tile sizes for each display class.

## Decision

- The shell and Settings use `graphics::page` of Core for the margin, the gap,
  the form width and the limit of a wide display. The values are density
  independent pixels with a base of 160.
- The status bar shows the title of the application in front. The desk shows no
  title. The battery symbol is removed, because it did not show a measured level.
- One formula gives the columns and the rows of the home grid from the size of
  the display. A display whose smaller side is less than 300 density
  independent pixels uses smaller tiles.
- A tile on a display that cannot hold the icon is the name only.
- The name in the status bar is the application name that the window holds. A
  guest sets it, so it does not identify the application. A rename sends no
  window event, so the desk reads the name again each second.
- The step of the first start keeps room for one row of controls. A lower
  window scrolls.
- An icon stays a coloured tile with the letters of the shortcut. The letters
  use the largest font whose line fills at most five eighths of the tile, or
  the medium font on a small tile.
- The pill stays at the bottom edge on the desk. This replaces the position in
  the strip of [0019](0019-full-screen-shell-with-edge-gestures.md). It still
  moves with the overview, and it rises with the finger when the window does not
  follow the finger.
- First start has a page background and a large title, without a card.
- The rows of the home grid divide the free height of the display. Without the
  strip, they also use its place, and the page dots are near the bottom edge.
- The form that creates the first account has a title. A form that is higher
  than its window starts at the top, so that a scroll reaches each field.

## Impact on the design priorities

- RAM. The desk holds two more object pointers and a counter. The login form holds one. The status bar has one label for the title, and it loses the battery label and a container.
- Flash memory. No image is added. The font sizes do not change here: a board selects them in Core with `XILA_FONT_SIZES`.
- CPU time. The desk compares the window in front with the named window and writes the label only after a change. It reads the name of a window without a name every 50 milliseconds, and the name of another window in front each second. Each read copies the name and the title.
- Security and stability. No change.
- Maintainability. The shell loses its own density scale. One formula gives the grid for small and for other displays.

## Alternatives that were rejected

- Image icons. Each image takes flash memory and, when it is decoded, RAM. Letters use a font that the image already contains.
- A title bar in each application. It takes the height of a second bar on a display of 320 pixels, and each application must draw it.

## Consequences

WebAssembly applications keep their fixed pixel sizes until the guest interface
gives them the density ([0054](0054-lay-out-applications-for-compact-displays.md)).
