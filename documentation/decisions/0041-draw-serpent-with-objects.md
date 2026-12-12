# 0041. Draw Serpent with LVGL objects and limit the line length

- Status: Accepted
- Date: 2026-12-09
- Source: Recorded ([Issue 436](https://github.com/xila-project/applications/issues/436))
- Crates: xila-serpent
- Review trigger: the guest graphics interface gets an animation call or shared guest styles, a board needs a line longer than 64 segments, or a 32-bit measurement shows that an object costs more than the 292 bytes of the 64-bit host.

## Context

Serpent is a snake-style game. The first design drew the field on one indexed canvas. The maintainer chose LVGL objects instead, so that the game moves objects and the graphics library redraws only the changed area.

Each LVGL object costs host heap. The guest graphics interface has no animation call and no shared guest style. The design priorities put RAM first.

## Decision

Draw each segment of the line as one LED object and the food as one badge object, inside one field object.

- Segments use the shared theme style of the LED. The food uses the destructive variant of the badge. No object has a local color, border or radius. The only local style properties of a segment are its size and its position.
- A normal tick moves the tail object to the new head cell with one `object_set_pos` call. A tick that eats moves the food with one more call. A tick that grows the line takes one more object: a hidden object of an earlier game, or a new one. The game never deletes an object while it runs.
- A restart hides the objects of the earlier game, and the next game reuses them.
- The line stops growing at 64 segments (`MAXIMUM_LENGTH`). Food that the line eats at this length still counts as a point.
- The guest uses a 48 KiB maximum linear memory and a 16 KiB stack. The linear memory at exit was 33,112 bytes after a run of 26 ticks.
- The game logic (`serpent::game`) uses no allocation and no graphics. It keeps the line in a ring buffer and the occupied cells in a bit set, so a game uses a fixed amount of memory.
- The best score is stored in an eight-byte file in the application data directory.

## Impact on the design priorities

Measured on 2026-12-09 on an x86_64 Linux host with the tests `serpent` and `serpent_memory` of `xila-wasm`:

- RAM: an added segment uses 292 bytes of host heap on the 64-bit host. A line of 64 segments uses 17,812 bytes more than a line of 3 segments. The cost on a 32-bit board is lower and was not measured. The cap bounds this cost.
- Flash memory: the release module has 47,485 bytes.
- CPU time: a normal tick makes one graphics call. The game logic needs 135 microseconds on average and the object update 96 microseconds in the interpreter of a debug host build (26 ticks).
- Security and stability: the guest has a bounded memory and a bounded number of objects. Only the calls of the guest graphics interface use `unsafe`. A missing or invalid best score file means a best score of 0. A missing audio device leaves the game silent.
- Maintainability: the rules have host tests that need no graphics. The interface is one module.

## Alternatives that were rejected

- **One indexed canvas**: one large buffer for the field, and a canvas redraw for each tick. The buffer size depends on the cell size, which makes the memory use depend on the display.
- **A fresh object for each new head and a deletion of the tail**: this allocates and frees one object for each tick and fragments the heap.
- **No limit on the line length**: the host heap then depends on the play time, and a long game can exhaust the memory of a small board.
- **A local color style for each segment**: this adds a style to the host heap for each object.

## Consequences

The line stops growing at 64 segments, which is 10 percent of the 640 cells of the field. A board with more RAM can raise `MAXIMUM_LENGTH`, which is one constant. A change of the cap needs a new heap measurement with `serpent_memory`.

## References

- [applications#436](https://github.com/xila-project/applications/issues/436)
- [Record 0037](0037-per-application-guest-stack.md)
- `executables/serpent/README.md`
