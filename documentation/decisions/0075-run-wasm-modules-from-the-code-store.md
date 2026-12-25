# 0075. Run WebAssembly modules from the code store

- Status: Proposed
- Date: 2026-12-25
- Source: [Applications #489](https://github.com/xila-project/applications/issues/489)
- Crates: `xila-wasm`
- Related: [0047](0047-run-guests-with-wamr-classic-by-default.md), [Core 0400](https://github.com/xila-project/core/blob/main/documentation/decisions/0400-store-immutable-images.md), [Core 0401](https://github.com/xila-project/core/blob/main/documentation/decisions/0401-run-native-images-from-the-code-store.md)
- Review trigger: A board supplies a package index, the interpreter can load immutable bytes upstream, or the cost on a board changes the choice.

## Context

The classic interpreter retains the module until unload. A writable copy
uses one byte of RAM for each file byte and each running guest. The
decision of 2026-12-13 in issue 489 permits an immutable mapping once
Core provides a store. The store identifies a generation by a number
and a digest. It does not select a package or grant permission to run it.

## Decision

Enable `code_store` only with WAMR classic. The board supplies a lookup
function on the store owner thread. The runner checks the installed
manifest, the protected path, the open file and the source limit first.
The lookup uses the original digest in that manifest. A protected
installation record binds this digest to the prepared digest, format,
length and generation. Never take the expected digest from the store
itself. The runner compares the original digest and format. `Store::inspect` checks
the prepared digest and supplies the address for data reads. The owner
immediately acquires the long-lived lease with that cached check and
checks the length. No other thread can retire or reserve an extent.
The address for instruction fetch can differ.

Format 1 changes only untyped `drop` and `select` with a known 64-bit
operand. The compiler of the guest emits standard WebAssembly.
`Runtime::prepare_binary` validates that input. It rejects internal
opcodes and replaces the wide operations with 0xc5 and 0xc6 in place.
The result has the same length. An unknown operand on an unreachable
path keeps the plain opcode. An explicit type on `select` already gives
the width. On every load WAMR validates the prepared bytes. It rejects
a wrong width in either direction. A change to this encoding requires
a new format number. Fall back to the file for an unknown format.

The launch owns the lease. The module borrows the launch and the
instance borrows the module. This keeps the bytes in place across a wait,
a cancellation and an update. The board must keep the bytes immutable
and exclude readers while a flash command closes the mapping.

A missing, busy, stale, corrupt or unmappable entry uses the normal file
read. If admission or loading fails for a mapped image, release its lease
and retry once through the file. Write one warning, because each such launch
costs the size of the module in RAM. The runner checks the file against the original digest, then
prepares its RAM copy. Both paths use the same read-only loader. A hit
does not read the file contents and cannot detect a change of those
contents that preserves the file size. Developer files always use RAM.
Wasmi still edits a copy. Both engines keep their existing launch limits.

## Proposed installation transaction

Keep the sealed file for recovery and for boards without a store. Populate
the store during installation under the package lock. A first launch would
need write access, block on erases and race package removal. Give each
installed executable its own generation. Do not share ownership of a
generation across packages with identical bytes.

1. Verify the original executable against the installed manifest. Prepare
   a writable copy. Keep the sealed file unchanged. Compute the digest of
   the prepared bytes and write them to a reservation in program units.
   Yield between erase blocks. Check the stored length and prepared digest
   with `Writer::verify`. If RAM or the store is full, install only the
   file. Discard a failed preparation. Keep every live extent in place.
2. Before activation, persist the pending generation, both digests with
   their algorithm identifiers, format, length, package, executable and
   previous generation in the protected package transaction. Activate
   the extent. Publish its selection with the sealed bundle. A missing
   selection means use the file.
3. On update, keep the old selection until the replacement commits.
   On removal, withdraw the selection with the package. Record retirement
   before discarding the old reference. Retire only generations owned by
   this transaction. Core prevents reuse until the last lease drops.
4. After a power cut, recover the package transaction before enabling
   lookups. Keep the generation selected by the recovered bundle. Check
   the generation and prepared digest together before retiring an unselected
   candidate. A lost activation can allow reuse of the generation number.
   If ownership is uncertain, disable the entry and keep the extent until
   reconciliation. Retry pending retirement before deleting its record.
   A reservation that never activated needs no store cleanup.

This requires durable changes in the package manager and coordination
with the board that owns the store. The current package journal cannot
record these steps. This change implements the reader only. For Wasmi,
installation must also validate the original module, rewrite its memory
and start sections, and bind the derived digest, rewrite version, memory
plan and initializer to the verified original. A digest of the original
file cannot authorize a different byte sequence.

## Impact on the design priorities

On 2026-12-25 a 32-bit x86 probe loaded and instantiated seven guest
binaries with stub imports and a 12 KiB interpreter stack. The measured
heap excludes guest linear memory, allocator headers and the file system.
The peak through instantiation equalled the live heap after creation of
the execution environment.

| Guest | File bytes | Writable copy | Mapped with table | Prepared mapping | Saved against copy |
|---|---:|---:|---:|---:|---:|
| calculator | 87248 | 119230 | 32383 | 32167 | 87063 |
| clock | 110268 | 143711 | 34085 | 33873 | 109838 |
| text_editor | 54466 | 82230 | 28248 | 28200 | 54030 |
| pixel_painter | 46391 | 72105 | 26138 | 26086 | 46019 |
| tile_merge | 38545 | 63037 | 24883 | 24847 | 38190 |
| serpent | 52606 | 80292 | 28216 | 28120 | 52172 |
| synth | 44462 | 70073 | 25968 | 25920 | 44153 |

The C interpreter archive for Cortex-M7 uses 102032 bytes of text and
initialized data with the option off, 101751 with the table and 101729
with preparation. Static RAM stays at 92 bytes. These are object sums
before the final link. The store costs the file size rounded up to
4096 bytes. The journal uses 8192 bytes once per store.

The table design used two flags per function and sorted offsets for
functions with both operand widths. A bit set indexed by code offset
used 3974 to 9952 more bytes than that table. Preparation saves another
36 to 216 bytes per module and removes the search. It requires a writable
copy during installation and two validation passes on a file fallback.

Median seconds for ten million iterations on 32-bit x86, seven runs.
The loop uses the last of 129 functions. The first 128 mix both widths.

| Loop | Writable copy | Table | Prepared |
|---|---:|---:|---:|
| 64-bit select and drop | 0.1553 | 0.2162 | 0.2151 |
| 32-bit select and drop | 0.1484 | 0.2276 | 0.2292 |
| Mixed select and drop | 0.2078 | 0.6203 | 0.3435 |
| Branch table | 0.1837 | 0.2578 | 0.2317 |
| Block with result | 0.1397 | 0.1950 | 0.1966 |

The interpreter still decodes local indices, block types and branch
depths. A prepared opcode could distinguish indexed blocks without
changing the size. It would need a check against the encoded type.
A different opcode could identify tables with single-byte depths.
A table with depths above 255 needs a different representation or a
scan. Format 1 keeps the original encodings for both instructions.

On x86-64 Linux a separate instrumented build ran each guest on the
320 by 240 headless test display. It used the RAM fallback, prepared the
file and ran the same interpreter dispatch as a mapped launch. It sent
a close request 100 milliseconds after detecting the first window.
All guests exited with status zero. There was no other input.

The first two columns count defined functions and functions that contain
both widths of untyped `drop` or `select`. The remaining columns count
executed instructions. Select includes wide selects. No guest executed
a wide drop or typed select. Block counts only the `block` opcode.

| Guest | Functions | Mixed | Drop | Select | Wide selects | Branch table | Block |
|---|---:|---:|---:|---:|---:|---:|---:|
| calculator | 159 | 15 | 54 | 251 | 1 | 6 | 1002 |
| clock | 177 | 10 | 556 | 1921 | 43 | 86 | 18446 |
| text_editor | 120 | 5 | 87 | 173 | 2 | 6 | 1439 |
| pixel_painter | 103 | 2 | 38 | 187 | 1 | 2 | 828 |
| tile_merge | 89 | 3 | 20 | 149 | 4 | 4 | 457 |
| serpent | 118 | 5 | 12 | 119 | 6 | 4 | 794 |
| synth | 100 | 2 | 49 | 161 | 1 | 4 | 1354 |
| Total | 866 | 42 | 816 | 2961 | 58 | 112 | 24320 |

Only 42 of 866 functions mixed the widths. Clock executed 43 of the 58
wide selects. These counts describe startup and shutdown. A timer can
change the counts between runs. They do not measure interactive use or
the time to read flash.

Measure real guest time on WT32-SC01 and WT32-SC01 Plus before enabling
a board. The STM32F746G-DISCO backend in [Platforms #728](https://github.com/xila-project/platforms/pull/728)
also needs tests of its mapping, caches and flash commands on hardware.

## Rejected alternatives

A sorted table needs a search for mixed-width functions. A bit set costs
up to 9952 more bytes per guest. A table for each function keeps RAM
allocated throughout execution. Preparation removes this metadata.
A first launch would require write access and an erase in the launch path.

## Consequences

The board must install and protect the record and keep the original file.
Every guest on a board with this feature uses the read-only classic
interpreter, including developer files and file fallbacks. The synthetic
loops took 1.26 to 1.65 times the stock time. The interpreter charges one
extra instruction per 16 skipped branch table labels. It completes the
branch before suspension. One long scan can exceed the remaining slice.
