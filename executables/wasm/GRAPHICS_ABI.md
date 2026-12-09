# WASM graphics ABI audit and roadmap

This document tracks the guest-facing LVGL ABI, not the browser display backend. It records a source audit of the current checkout; counts are configuration-specific and are not runtime benchmarks.

## Current audit

| Surface | Current state |
| --- | --- |
| Enabled LVGL widget families | 28 surveyed in `subsystems/graphics/include/lv_conf.h` |
| Guest Rust wrappers emitted | Filtered to the 137 currently host-supported calls |
| Host-dispatched calls | 137 after Grid/Flex, local style/font, range, selection, LED, Calendar, Spinbox, Chart, Line, List, Tileview, and shadcn theme additions; unsupported IDs return `GraphicsError::Unsupported` |
| Widget families with usable constructors | Button, Buttonmatrix, Checkbox, Label, Tabview, Textarea, Keyboard, Calendar, Spinbox, Chart, Line; Xila Window/Object/IndexedCanvas are extra abstractions |
| ABI IDs | Legacy calls are alphabetically numbered from discovered signatures; Xila extensions use append-only IDs starting at `0xf000` (Grid `grid_fr` is `0xf006`) |
| Object registry | Per-VM sorted `Vec<u32>` handle table (no fixed VM cap) over `lvgl_rust` 32-bit generational handles (`Handle::into_raw()`, 16-bit slot + 16-bit generation, 65,536 reuse generations), O(1) `find_handle()` reverse lookup filtered by VM table, and a sparse sorted side table only for retained resources and alias kinds; both live in Core's `graphics::call::State` |
| Per-object adapter allocation | Zero host allocations for plain widgets (no `Rc`, no per-object LVGL delete callbacks); one global `set_free_observer` reclaims side-table resources on deletion |
| Events | Native queue initial capacity 10 is not a hard bound; key is recorded natively but not returned by the current guest pop calls |
| Images | LV_USE_IMAGE is enabled, but surveyed LVGL FS adapters and optional PNG/JPEG/GIF decoders are disabled; an image constructor alone would not provide VFS-backed loading |
| Fonts/theme | Guests can select six host ROM-backed semantic font roles and four theme surfaces; broad property/theme coverage is still incomplete |

The build-time `GraphicsRegistry` (declared in `graphics_bindgen::abi`) filters guest Rust/C wrappers here and generates Core's host `Function` table and dispatch from the same selected-name set. It emits `graphics_abi_inventory.json` into Cargo's `OUT_DIR`; this is a build artifact, not linked runtime metadata. The current inventory contains 1,051 discovered calls, with 142 guest-callable/host-dispatched and 909 excluded. It records signatures, IDs, adapter classes, ownership and unsupported reasons. Generated scalar geometry dispatch requires explicit object-handle and signed-scalar policies; no guest word is forwarded as a native pointer. Grid descriptors, Calendar records, Chart series slots, Line points, List strings, Tileview navigation, and shadcn theme selectors use named custom adapters. Both engines provide the `host.xila_graphics_call_retry` import. Rebuild guests that use the previous import. Function IDs are unchanged. Guest handles and the argument to `object_delete(u32)` are 32 bits. Guests read the version and features with `abi_information` and check them with `require_graphics`.

Minor version 1 adds `window_wait_event`. The WebAssembly host suspends the guest in this call until an event, a stop request, a signal or the time limit arrives (record 0033). The guests of this repository call it when their event queue is empty and ask for minor version 1 (`GUEST_MINIMUM_MINOR`), so a host with minor version 0 rejects them at the version check.

The existing adapter passes validated NUL-terminated guest strings directly to LVGL's synchronous copying setters without a host allocation, stores retained button maps and indexed canvases as single host allocations in the sparse side table, validates guest memory spans, and gates LVGL work under the graphics-manager lock. These are invariants to preserve, not evidence that all widget/resource paths are complete.

### Enabled widget coverage

The LVGL configuration disables the Animimg, Arclabel, Imagebutton, Menu and Table widgets. They have no calls in the inventory.

| LVGL family | Current host coverage | Remaining vertical slice |
| --- | --- | --- |
| Button | Constructor only | label/child behavior, state and click/value events |
| Buttonmatrix | Constructor, copied map, selected index | button control/width/text queries and selected event |
| Checkbox | Constructor, text | checked state/query and value event |
| Label | Constructor, copied text | long mode, alignment, wrap/selection and text queries |
| Tabview | Constructor, add tab, active-index query | active-tab setter, tab handles and change events |
| Textarea | Constructor, copied text, one-line/max-length, text output | placeholder, cursor/selection, editing options/events |
| Keyboard | Constructor, textarea attachment | mode, button map/state and key event payload |
| Arc | Constructor, range/value/mode | angle/background/rotation APIs and value-change tests |
| Bar | Constructor, range/value/start-value/mode/orientation | orientation/value events and modes verified against app use |
| Slider | Constructor, range/value/start-value/mode/orientation | orientation/value events and range mode tests |
| Switch | Constructor, orientation; generic checked state | toggle convenience/query and value-event tests |
| Spinner | Constructor, animation parameters, duration/sweep queries | lifecycle/event tests |
| Dropdown, Roller | Constructors, bounded copied options, selection/count/highlight/open state and selected text | per-widget event integration and additional navigation/query operations |
| LED | Constructor, bounded brightness setter, on/off/toggle operations | color property and guest brightness query |
| Calendar | Constructor, today/shown date, copied highlighted dates, shown-date query | pressed-date selection query/events, day-name/header configuration |
| Spinbox | Constructor, validated range/value/step/digit format, rollover, increment/decrement | cursor/digit-direction controls and keyboard integration |
| Chart | Constructor, type, point count, axis ranges, bounded series slots/value set/query | events, update mode, multi-axis details and interaction queries |
| Line | Constructor, copied/retained points and y-inversion | styling helpers, point query and lifecycle runtime test |
| List | Constructor, bounded text sections/buttons, safe child handles, button text update | selection/event integration, icons and query operations |
| Tileview | Constructor, bounded tile creation, active-tile navigation/query | selection events and active row/column query |
| Msgbox | Not implemented | button handles, navigation and cleanup |
| Canvas, Image | IndexedCanvas Xila helper only; LVGL families not adapted | host-owned image/frame resources and explicit quotas/lifetimes |
| shadcn primitives | Badge label, Card surface, Button variants, input error state via `lvgl_theme_shadcn` | additional themed composition helpers and palette selection through guest ABI |

On platforms with a touch display, the system keyboard opens when the user taps
any text area, including text areas created by guests. Use the text area
directly for ordinary text entry, and do not create a Keyboard widget for it:
a second keyboard would appear next to the system one. The system keyboard
works alongside physical keyboards.

This matrix distinguishes enabled LVGL code from practical guest usability. Constructor-only support does not satisfy the #483 acceptance criteria.

## Changes in the layout/style tranches

Host adapters support position, size, x/y/width/height queries, object alignment, layout update, flex alignment, and selecting only LVGL's built-in default/flex/grid layout IDs. Grid track arrays are copied, sentinel-checked, limited to 31 tracks per axis and 512 retained descriptors per VM, then kept alive until layout replacement or native deletion completes. Grid cell positions/spans and alignment selectors are validated. The `grid_fr` helper encodes fractional tracks through append-only Xila ID `0xf006` rather than adding `lv_grid_` to the alphabetically numbered legacy LVGL catalog. Signed coordinates and dimensions are checked for valid memory32/memory64 encodings before LVGL calls; geometry remains handle-based and returns scalars rather than native structs or pointers.

The current style slice adds RGB888 local background/text/border colors, background opacity, border side/width, radius, text alignment, min/max dimensions, semantic theme surfaces and six host-owned font IDs. Style part/state selectors are restricted to known LVGL values. No guest-native style or font pointer is accepted. The range-control slice adds bounded range/value/mode/orientation operations for Arc/Bar/Slider, Switch orientation/state operations, and Spinner animation configuration.

Dropdown/Roller receive newline-separated guest options synchronously; LVGL's dynamic APIs copy them, so guest pointers are not retained. Inputs are capped at 1,024 bytes and 64 options per object, with an 8,192-byte per-VM high-water budget (conservative on replacements because LVGL setters return no allocation status). Infinite Roller mode is limited to 512 input bytes to bound LVGL's repeated option buffer.

## Reviewable PR roadmap

1. **Fundamental geometry/layout (in progress):** expose safe position/size/align and flex/grid operations; add host/guest ABI tests and document the API.
2. **ABI manifest and inventory:** derive guest exposure and host dispatch metadata from one declared support list; generate deterministic per-symbol classifications and compatibility fingerprint/capability inquiry while preserving legacy IDs.
3. **Theme, styles and fonts:** validated local style properties and semantic theme/font IDs; no raw `lv_style_t`/`lv_font_t` pointers.
4. **Object registry (done):** per-VM sorted `Vec<u32>` handle table and `lvgl_rust` 32-bit generational handles (`Handle::into_raw()`, 65,536-reuse generation), global `set_free_observer` reclamation, O(1) `find_handle()` reverse lookup, slot reuse, and sparse side table for retained 1-allocation resources and alias kinds.
5. **Events and controls:** versioned bounded event payload with key/target identity, followed by complete vertical slices for common controls and existing partial widgets.
6. **Advanced resources/widgets:** separately scoped bounded list/table/menu/chart/image and VFS-backed asset ownership work.
7. **Integration:** standalone WASM UI acceptance, migration/limits docs, native/browser tests and available MCU checks.

Tasks 1-3 are separable from the registry data structure for scalar handle calls, but new resource-retaining APIs should wait for the ownership/cleanup contract. The event work depends on the registry's stable identity lifecycle.

## Validation status and limitations

- `cargo +stable test -p xila-graphics-bindgen` passed (6 tests).
- Host and memory64 `cargo check -p xila-wasm ... --tests` passed for the geometry/layout change.
- Native `graphics_core` test execution currently fails at link time because the local LVGL archive does not define Xila's generated font symbols (`font_montserrat_*`, `font_unscii_*`). The documented x86_64 test target is also not installed; this environment's host target is aarch64. Thus the new runtime integration assertions have been type-checked but not executed here.
- No ESP32-S3 build, allocation profile, fragmentation benchmark, lock timing, browser app acceptance, or peak-RAM measurement has been run. No performance/MCU cost estimate is asserted as a measurement.
- PRs and child issues are to be opened per tranche; #483 must remain open until its acceptance criteria are satisfied.

## System file picker

`file_picker_create(parent, mode, initial)` creates a graphics-owned LVGL component under an application object. Modes are `0` (open existing file), `1` (save file path), and `2` (directory). `initial` is a copied absolute Xila VFS path of at most 1,023 UTF-8 bytes. The component captures the guest task's VFS identity; its private child controls never receive guest handles. Browsing retains 16 entries per page and reports filesystem errors inside the picker.

Poll `file_picker_get_status(picker)` for `0` (pending), `1` (selected), or `2` (cancelled). On selection, `file_picker_get_path(picker, buffer, size)` copies the absolute UTF-8 path with its NUL terminator and returns the byte length excluding NUL. It returns `-1` without a selection. Invalid memory and short buffers return ABI errors and preserve the result for retry. Call `file_picker_reset(picker, mode, initial)` to reuse the same handle for another request. It clears the old result and returns to pending with the new mode/path; invalid reset arguments leave the old result intact. Retaining and resetting the picker avoids spending a new monotonic registry handle for each dialog. Use `object_delete` when the component is no longer needed; deleting its parent also releases it and restores keyboard focus.

Selection does not create or truncate a file. Save checks existing-file write access or parent-directory create authorization. The consuming application still performs the actual operation, which rechecks permissions, and owns overwrite policy. Native callers use `graphics::FilePicker::new` with an explicit VFS/task under the graphics lock and poll the same status/path behavior.

These helpers use append-only IDs `0xf02d` through `0xf030`. The Text Editor demonstrates Open, Save, and Folder selection; cancelling leaves its document and path unchanged.
