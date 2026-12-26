# WASM graphics ABI

This document describes the guest-facing LVGL ABI of this repository. It does not describe the browser display backend. Core declares the ABI in `graphics_bindgen::abi` and executes the calls in `graphics::call`. The revision of Core in `Cargo.lock` defines the behaviour. Open work is in [core#483](https://github.com/xila-project/core/issues/483) and, for the memory footprint, in [core#617](https://github.com/xila-project/core/issues/617).

## Interface

| Surface | Behaviour |
| --- | --- |
| Guest wrappers | The guest Rust and C wrappers contain only the calls that the host executes |
| Unsupported calls | An identifier without a host adapter returns `GraphicsError::Unsupported` |
| Identifiers | Each supported call has a fixed identifier in the declaration. Retired identifiers stay reserved. Xila calls use identifiers from `0xf000` |
| Object handles | 32-bit generational handles that `lvgl_rust` allocates. LVGL stores the handle in the object. Each VM has a sorted handle table without a fixed limit. A side map holds the resources that LVGL borrows from the host |
| Deletion | One free observer releases the side resources when LVGL deletes an object. A plain widget needs no host allocation of its own |
| Events | Each window has a ring of 16 events that does not allocate. `window_pop_event` returns a version 1 record with the event code, the target handle and, when present, the key and the pointer position |
| Images | LVGL image support is enabled. The LVGL file system adapters and image decoders are disabled, so the ABI cannot load an image from a file |

The build-time `GraphicsRegistry` filters the guest wrappers and generates the host `Function` table and dispatch from the same declaration. It writes `graphics_abi_inventory.json` to Cargo's `OUT_DIR`. The inventory lists each discovered call with its signature, identifier, adapter class, ownership and, for an excluded call, the reason. It is a build artifact and is not part of the program. Generated scalar geometry dispatch requires explicit object-handle and signed-scalar policies; no guest word is forwarded as a native pointer. Grid descriptors, Calendar records, Chart series slots, Line points, List strings, Tileview navigation, and shadcn theme selectors use named custom adapters. Both engines provide the `xila_v1.graphics_call` import. A newer host can report a longer `AbiInformation`: guests read the part that they know. Guest handles and the argument to `object_delete(u32)` are 32 bits. Guests read the version and features with `abi_information` and check them with `require_graphics`.

Minor version 1 adds `window_wait_event`. The WebAssembly host suspends the guest in this call until an event, a stop request, a signal or the time limit arrives (record 0033). The guests of this repository call it when their event queue is empty and ask for minor version 1 (`GUEST_MINIMUM_MINOR`), so a host with minor version 0 rejects them at the version check.

The adapter passes validated NUL-terminated guest strings directly to LVGL's synchronous copying setters without a host allocation. It stores button maps and indexed canvases as single host allocations in the side map. It validates guest memory spans and does LVGL work only under the graphics lock.

## Widget coverage

The LVGL configuration disables the Animimg, Arclabel, Imagebutton, Menu and Table widgets. They have no calls in the inventory.

The table lists the calls that are specific to a widget. The generic object calls (size, position, flags, states, style and layout) and the window events also apply.

| LVGL family | Host support |
| --- | --- |
| Button | Constructor only |
| Buttonmatrix | Constructor, copied map, selected index |
| Checkbox | Constructor, text |
| Label | Constructor, copied text |
| Tabview | Constructor, add tab, active-index query |
| Textarea | Constructor, copied text, one-line/max-length, password mode, text output |
| Keyboard | Constructor, textarea attachment |
| Arc | Constructor, range/value/mode |
| Bar | Constructor, range/value/start-value/mode/orientation |
| Slider | Constructor, range/value/start-value/mode/orientation |
| Switch | Constructor, orientation; generic checked state |
| Spinner | Constructor, animation parameters, duration/sweep queries |
| Dropdown, Roller | Constructors, bounded copied options, selection/count/highlight/open state and selected text |
| LED | Constructor, bounded brightness setter, on/off/toggle operations |
| Calendar | Constructor, today/shown date, copied highlighted dates, shown-date query |
| Spinbox | Constructor, validated range/value/step/digit format, rollover, increment/decrement |
| Chart | Constructor, type, point count, axis ranges, bounded series slots/value set/query |
| Line | Constructor, copied/retained points and y-inversion |
| List | Constructor, bounded text sections/buttons, safe child handles, button text update |
| Tileview | Constructor, bounded tile creation, active-tile navigation/query |
| Msgbox | None |
| Canvas, Image | None. The Xila `IndexedCanvas` helper draws indexed pixels |
| shadcn primitives | Badge label, Card surface, Button variants, input error state via `lvgl_theme_shadcn` |

On platforms with a touch display, the system keyboard opens when the user taps
any text area, including text areas created by guests. Use the text area
directly for ordinary text entry, and do not create a Keyboard widget for it:
a second keyboard would appear next to the system one. The system keyboard
works alongside physical keyboards.

## Layout, style and option calls

Host adapters support position, size, x/y/width/height queries, object alignment, layout update, flex alignment, and selecting only LVGL's built-in default/flex/grid layout IDs. Grid track arrays are copied, sentinel-checked, limited to 31 tracks per axis and 512 retained descriptors per VM, then kept alive until layout replacement or native deletion completes. Grid cell positions/spans and alignment selectors are validated. The `grid_fr` helper (Xila identifier `0xf006`) encodes fractional tracks. Signed coordinates and dimensions are checked for valid memory32/memory64 encodings before LVGL calls; geometry remains handle-based and returns scalars rather than native structs or pointers.

Style calls set RGB888 local background/text/border colors, background opacity, border side/width, radius, text alignment, min/max dimensions, semantic theme surfaces and six host-owned font IDs. Style part/state selectors are restricted to known LVGL values. No guest-native style or font pointer is accepted. Range calls set bounded range, value, mode and orientation for Arc, Bar and Slider. Switch calls set the orientation and state. Spinner calls set the animation.

Dropdown/Roller receive newline-separated guest options synchronously; LVGL's dynamic APIs copy them, so guest pointers are not retained. Inputs are capped at 1,024 bytes and 64 options per object, with an 8,192-byte per-VM high-water budget (conservative on replacements because LVGL setters return no allocation status). Infinite Roller mode is limited to 512 input bytes to bound LVGL's repeated option buffer.

## System file picker

`file_picker_create(parent, mode, initial)` creates a graphics-owned LVGL component under an application object. Modes are `0` (open existing file), `1` (save file path), and `2` (directory). `initial` is a copied absolute Xila VFS path of at most 1,023 UTF-8 bytes. The component captures the guest task's VFS identity; its private child controls never receive guest handles. Browsing retains 16 entries per page and reports filesystem errors inside the picker.

Poll `file_picker_get_status(picker)` for `0` (pending), `1` (selected), or `2` (cancelled). On selection, `file_picker_get_path(picker, buffer, size)` copies the absolute UTF-8 path with its NUL terminator and returns the byte length excluding NUL. It returns `-1` without a selection. Invalid memory and short buffers return ABI errors and preserve the result for retry. Call `file_picker_reset(picker, mode, initial)` to reuse the same handle for another request. It clears the old result and returns to pending with the new mode/path; invalid reset arguments leave the old result intact. Retaining and resetting the picker avoids spending a new monotonic registry handle for each dialog. Use `object_delete` when the component is no longer needed; deleting its parent also releases it and restores keyboard focus.

Selection does not create or truncate a file. Save checks existing-file write access or parent-directory create authorization. The consuming application still performs the actual operation, which rechecks permissions, and owns overwrite policy. Native callers use `graphics::FilePicker::new` with an explicit VFS/task under the graphics lock and poll the same status/path behavior.

These helpers use append-only IDs `0xf02d` through `0xf030`. The Text Editor demonstrates Open, Save, and Folder selection; cancelling leaves its document and path unchanged.
