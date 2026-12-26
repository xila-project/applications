# Pixel Painter

A Wasm drawing app for Xila, built for `wasm32-wasip1` and launched through
`/applications/executables/wasm /applications/bundles/dev.xila.pixel-painter/executables/pixel_painter.wasm`.
It uses the checked guest graphics ABI
and WASI file I/O, and is bundled in the native and browser demonstrations.

![Pixel Painter with a drawing of a house and a sun](screenshots/main.png)

Draw with a mouse or touch. The palette buttons are white (W, eraser), ink (K),
red (R), blue (B), green (G), yellow (Y), violet (V), and brown (Br). Choose a
1, 3, or 5 pixel square brush. Undo restores the previous stroke or Clear action.
The 160×100 logical picture scales to the available canvas with letterboxing;
resizing or rotating the display preserves the drawing.

Choose **Open** or **Save as** to open the system file browser. The initial path
is `<home>/applications/dev.xila.pixel-painter/data/drawing.xpnt` in the user's home
(`/users/<user name>` for new accounts). The launcher creates the data directory
for each user. You can also browse to a mounted SD card. Saving requires write
permission for the destination.

An optional first command-line argument names a drawing, which opens at the
start. The File Manager uses it. If it does not open, **Save as** suggests the default path. The default
path can name an existing drawing, and **Save as** replaces it. After a
successful Open or Save as, the next picker starts at that file. Cancelling the
picker keeps the drawing and path unchanged.

XPNT version 1
files contain an eight-byte header (`XPNT`, version 1, width 160, height 100, reserved
0) followed by 16,000 palette indexes in row order. Opens reject wrong dimensions,
invalid palette indexes, truncated files, and trailing data before modifying the
current drawing. Reads are bounded to 16,009 bytes, even for larger inputs.

Open and Close each require a second attempt before discarding unsaved work.
Clear can be undone. Failed reads/writes leave the drawing in memory and show a
translated status message. Saving writes the chosen file directly: WASI currently
has no rename/sync adapter, so a failed write may leave that file incomplete.
Successful Save as does not promise power-loss durability. The browser demo's OPFS
autosave/shutdown flow handles persistence of its virtual disk.

The guest stores 16 KB of pixels and a 16 KB undo snapshot, plus a temporary
16 KB file buffer during saves/opens. The host owns a separate 16 KB indexed image
and 1 KB palette. LVGL/widget/rendering allocations are additional. Uploads copy
guest data; no guest address survives an ABI call. The host caps canvas pixels
at 65,536 per VM and reclaims them after native object deletion or VM teardown.

## Build and test

Use the repository's configured development shell:

```sh
cargo test -p xila-pixel-painter
cargo build -p xila-pixel-painter --target wasm32-wasip1 --profile release-wasm
cargo clippy -p xila-pixel-painter --target wasm32-wasip1 --all-targets -- -D warnings
cargo test -p xila-wasm --features graphics,xila/graphics_rendering_xrgb8888 --test graphics_canvas --test pixel_painter
mise run run:cargo -- -p xila-native-example
```

Smoke test: launch Pixel Painter from the desk, draw a fast diagonal,
switch colors and brush sizes, undo a stroke, Clear and Undo, Save as, reopen,
and resize the window. Cancel an Open or Save as and confirm the drawing
remains available. Reopen a saved picture after restarting the demo, and test
the unsaved Open/Close confirmations. The runtime test also executes the real
guest through Wasmi and checks pointer snapshots, Save/Open, Clear/Undo, corrupt
file handling, and window cleanup.

WT32-SC01 Plus validation remains part of #320, #321 (display), #322 (touch), and
#325 (SD). Host/Wasm checks do not establish physical-board correctness.

## Design decisions

- [0005. Release each Wasm application separately with release-plz and a signed bundle](../../documentation/decisions/0005-per-application-releases.md)
- [0013. Link guests with byte-sized memory pages and a 32 KiB stack](../../documentation/decisions/0013-byte-pages-and-32kib-stack.md)
- [0014. Shrink release guests with a size profile and wasm-opt](../../documentation/decisions/0014-size-profile-and-wasm-opt.md)
- [0018. Apache-2.0 licence with the crate manifest as single source](../../documentation/decisions/0018-apache-2-0-licence-with-manifest-single-source.md)
- [0036. Build released guests with a standard library for size and abort on panic](../../documentation/decisions/0036-standard-library-for-size-and-immediate-abort.md)
