# Serpent

A snake-style game for Xila, built for `wasm32-wasip1` and launched through
`/applications/executables/wasm /applications/bundles/dev.xila.serpent/executables/serpent.wasm`. The player steers a
growing line on a grid of 32 by 20 cells and collects food. The game ends when the line
hits a wall or itself.

![Serpent during a game](screenshots/main.png)

## Play

- Steer with the arrow keys or the keys W, A, S and D, with a swipe on the field, or with
  the four buttons next to or below the field.
- The first direction starts the game. A reversal into the neck of the line is ignored.
  The game keeps two turns that arrive inside one tick, so a quick U-turn through a side
  cell works.
- P and the space bar pause and resume. R restarts. The Pause and Restart buttons do the
  same. The Enter key is not a command, because it also clicks the button that has the
  focus.
- Each food gives one point. The tick period starts at 200 ms (5 ticks per second) and
  decreases by 3 ms for each point down to 100 ms (10 ticks per second).
- The best score is stored in `<home>/applications/dev.xila.serpent/data/best_score.bin` (the
  directory that the launcher provides as `XILA_APPLICATION_DATA`). The file has eight
  bytes: the magic `SRPT` and the score as a little-endian `u32`. A missing or invalid file
  means a best score of 0. The game writes the file when a game ends, when the player
  restarts and when the window closes, and only if the best score improved.
- Short tones play through `/devices/audio/playback` when the line eats and when the game
  ends. The tones use 32-bit float samples. If the device does not exist, cannot be
  opened or has another format, the game stays silent and works as usual.

## Options

The runtime passes arguments after `--` to the guest.

- `--measure`: at exit, print the number of ticks, the average and maximum time of the game
  logic and of the object update for one tick, in microseconds, the average and maximum
  number of graphics calls for one tick, and the size of the guest linear memory in
  bytes. The linear memory never shrinks, so its size at exit is the peak. Use the option to
  compare the WebAssembly engines on a board.

## Design

The game rules are in the library of the crate (`serpent::game`). They use no allocation
and no graphics. A seeded generator (xorshift32) places the food, so the same seed and the
same turns give the same game. The same library holds the key and swipe translation, the
layout of the field, the tone generator, the format of the best score file and the
statistics of `--measure`. The host tests of the crate cover all of them.

The interface draws the line with LVGL objects, not with a canvas:

- The field is one object. Each segment is one LED object, and the food is one badge. All
  segments use the shared theme style of the LED, and the food uses the shared destructive
  style of the badge. No object has a local color, border or radius. The only local style
  properties of a segment are its size and its position.
- A step that does not grow the line moves the tail object to the new head cell. This is one
  `object_set_pos` call. A step that eats food adds one `object_set_pos` call for the food.
  A step that grows the line takes one more object, either a hidden object of an earlier
  game (`object_remove_flag` and `object_set_pos`) or a new LED (`led_create`,
  `object_remove_flag`, `object_set_size` and `object_set_pos`). No object is deleted
  while the game runs, and no allocation happens for a tick.
- A full update happens only at the start, at a restart and when the play area changes
  size. A restart hides the objects of the earlier game, and the next game reuses them.
- The guest graphics interface has no animation call, so the movement is a position change
  for each tick.
- The tick loop uses `wait_window_event` with the time that remains until the next tick.
  The tick period comes from the monotonic clock, not from the number of events. A loop
  that falls behind by more than one period does not run several ticks to catch up.

### Line length limit

Each segment is one LVGL object on the host heap. The line stops growing at 64 segments
(`MAXIMUM_LENGTH`). Food that the line eats at this length still counts as a point. The
reason is the heap: the objects of a full line use about 18 KB more host heap than a line of 3 segments on a 64-bit host
(see the measurements), and the design priorities put RAM first. A longer line needs a
higher cap and one more object each. The cap is one constant and no other code depends on
its value.

### Measurements

Measured on 2026-12-09 on an x86_64 Linux host, with the real guest in the Wasmi runtime of
`xila-wasm` (debug build of the host) and the host tests below.

| Quantity | Value |
| --- | --- |
| Release `.wasm` file (`mise run build:applications`, `wasm-opt -Oz`) | 47,485 bytes |
| Initial and maximum guest linear memory (stack 16 KiB) | 20,832 and 49,152 bytes |
| Guest linear memory at exit after a 26-tick run (peak) | 33,112 bytes |
| Host heap for each added segment object (64-bit host) | 292 bytes |
| Host heap with a line of 3 segments, above the state before the launch | 462,558 bytes |
| Host heap with a line of 64 segments, above the state before the launch | 480,370 bytes |
| Graphics calls for a normal tick | 1 (`object_set_pos`) |
| Graphics calls for a tick that eats and does not grow the line | 2 |
| Graphics calls for a tick that grows the line | 3 (hidden object reused) or 5 (new object) |
| Game logic for one tick, average and maximum (26 ticks) | 135 and 244 microseconds |
| Object update for one tick, average and maximum (26 ticks) | 96 and 206 microseconds |

The host heap values were read with the tracking allocator of the host tests. The harness
is a 64-bit process, so pointers are twice as large as on a 32-bit board. The cost for a
segment on a 32-bit board is lower. It was not measured, because no 32-bit host harness
exists. The heap values include the whole graphics stack of the test, so only the
difference between the two lines is a cost of the game: 61 added segments use 17,812
bytes. The timings come from the interpreter in a debug build of the host. They are a
baseline to compare the WebAssembly engines, not values for a board.

## Build and test

```sh
cargo test -p xila-serpent
cargo clippy -p xila-serpent --target wasm32-wasip1 --all-targets -- -D warnings
mise run build:applications
cargo test -p xila-wasm --features graphics,xila/graphics_rendering_xrgb8888 --test serpent
cargo test -p xila-wasm --features graphics,xila/graphics_rendering_xrgb8888 --test serpent_memory -- --nocapture
```

The `serpent` host test runs the real guest in the native host. It starts the game with a
button, steers the line to the food with the buttons, pauses and resumes, runs the line
into a wall, checks the best score file, restarts, starts a game with a swipe, closes the
window and starts the game again to check that it loads the stored best score. The
playback device does not exist in the harness, so the test also covers the silent
fallback. The `serpent_memory` test prints the host heap for a short line and for a line
of the maximum length.

The host tests do not establish behavior on a board. Touch input, the font and the size of
the field on a physical display need a check on the board.

## Design decisions

- [0005. Release each Wasm application separately with release-plz and a signed bundle](../../documentation/decisions/0005-per-application-releases.md)
- [0014. Shrink release guests with a size profile and wasm-opt](../../documentation/decisions/0014-size-profile-and-wasm-opt.md)
- [0018. Apache-2.0 licence with the crate manifest as single source](../../documentation/decisions/0018-apache-2-0-licence-with-manifest-single-source.md)
- [0033. Wait for window events and signals without polling](../../documentation/decisions/0033-wait-for-window-events-and-signals.md)
- [0037. Choose the WebAssembly guest stack size per application](../../documentation/decisions/0037-per-application-guest-stack.md)
- [0041. Draw Serpent with LVGL objects and limit the line length](../../documentation/decisions/0041-draw-serpent-with-objects.md)
