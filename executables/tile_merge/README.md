# Tile Merge

Swipe across the 4 by 4 board or use the arrow keys to slide the tiles.
Matching tiles that meet merge once per move. The merged value adds to your
score. A move that changes the board adds a new tile. The game ends when
there are no empty cells and no adjacent matching tiles.

![Tile Merge during a game](screenshots/main.png)

Select **Restart** twice to start over during a game. A swipe, arrow key or
Escape cancels the confirmation. After the game ends, select **Restart** once.

The guest saves the best score when the game ends, before a restart and when
the window closes, not after each move, to limit flash writes. A score reached
in a game that the system stops before one of these events is lost. The file is
`best.score` in the directory that
`XILA_APPLICATION_DATA` supplies. The Wasm runner sets this directory to
`<home>/applications/dev.xila.tile-merge/data/` for the installed package and
`<home>/applications/tile_merge/data/` for a development launch. A missing or
invalid record gives a best score of zero. The record consists of the
four bytes `XTM1` followed by an unsigned, 64-bit little-endian score.

The rules use a fixed-size board and a seeded random number generator.
A move uses stack storage in the guest. The interface reuses its LVGL
objects and updates only the cells whose values change. The guest reserves a
16 KiB stack and limits linear memory to 48 KiB because the host allocates
the full declared limit when it loads the application.

## Build and test

```sh
cargo test --locked -p xila-tile-merge
mise run build:applications
cargo test --locked -p xila-wasm --features graphics,xila/graphics_rendering_xrgb8888 --test tile_merge
```

The signed package identifier is `dev.xila.tile-merge`. For a development
launch, put the guest at `/applications/executables/tile_merge` and run
`/applications/executables/wasm --developer-mode /applications/executables/tile_merge`.
