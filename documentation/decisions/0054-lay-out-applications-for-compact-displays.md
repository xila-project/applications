# 0054. Lay out applications for compact displays

- Status: Proposed
- Date: 2026-12-20
- Source: [Issue 558](https://github.com/xila-project/applications/issues/558)
- Crates: `xila-wasm` (guest `layout` module), `xila-graphical-shell` and the graphical applications
- Review trigger: A supported display cannot fit the controls, or the shell changes the height of the home indicator.

## Context

On a 480 by 320 display, several applications drew their last line under the
home indicator. Cards in Home Assistant and Dashboard did not fill their row
and had different widths. Results were plain text lines, and some controls
were default text buttons such as `Toggle`, `+`, `-` or `^`. Most
applications started with a header row that only repeated their own name.
Each application chose its own paddings and button sizes.

## Decision

Keep the colors of the Core theme. Use only the theme roles and the colors
that an application already defines. This record is about layout only.

The graphical shell sizes each application window to the window area minus
the home indicator area (the pill and its rest distance above and below it).
Applications use all of their window and keep no bottom margin of their own.
The desk keeps the full height, because it places the pill itself.

The guest `layout` module of `xila-wasm` gives the shared layout:

- `GAP` (4 pixels) between related items and `INSET` (8 pixels) inside cards
  and windows.
- `ACTION` (40 pixels) for the side of a top bar action or a media control.
- `bar`: a top bar row with the context at the left (for example a status, the
  current folder or the current page) and the actions at the right.
- `CardGrid`: cards in equal columns with equal gutters. A card can span
  several columns. Each row is its own grid, so that a long list of cards
  stays below the host limit of 31 tracks for each axis.

An application does not show its own name in a header: the user opened it
from its icon. Add a top bar only when it shows context or actions, for
example the name of an imported dashboard or the refresh and settings buttons.
Otherwise the content starts at the top of the window.

Use the existing font sizes: small (10 pixels) for metadata and status lines,
medium (14) for body text, large (18) for titles and keys, extra large (28)
for one main value. Show a state with a widget, for example a switch for an
on and off entity or a bar for a score. Use symbols of the built-in symbol
font for icon buttons. An empty view tells the user what to do next.

## Impact on the design priorities

- Flash memory: The shell change adds a few instructions to the window
  placement. The `layout` module is guest code: only the Wasm modules that use
  it grow. The pull requests give the measured module sizes.
- RAM: No static data is added. `CardGrid` keeps four values on the stack.
  Each card row adds one container object.
- CPU time: The shell places the windows again only when the window area
  changes its size.

## Alternatives that were rejected

- A bottom margin in each application duplicates the shell geometry and must
  change in every application when the home indicator changes.
- One grid for all cards cannot hold more than 31 rows on the host.
- New colors or larger fonts change the theme or add flash memory for each
  size.
- A header with the application name in every application uses about 40
  pixels of a 320 pixel display and gives no information.
