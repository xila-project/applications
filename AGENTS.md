# Applications development

Preserve the xila-wasm host runtime, guest API, ABI translation tests, and guest and native application behavior, installation paths and translation IDs. Guest dependencies on `xila-wasm` must disable default host features. Use `mise run check:guest`, `mise run build:applications` and targeted host tests. The platform test harness is a development dependency; do not introduce duplicate Core crate identities or production dependencies on Platforms. Graphics host builds require `npm ci` and the pinned converter configured in `.cargo/config.toml`.

- **Rust version.** Pin Rust 1.100.0 for development and CI and declare 1.100 as the MSRV (`rust-version`), following the esp-rs Xtensa toolchain base. Use only language features and `std` or `core` APIs available in Rust 1.100. Raise the version only when esp-rs publishes a new base, and update every Xila repository together. Rust native executables that use `build-std` use a separate nightly toolchain (xila-project/core#687).

## Design priorities

Treat Xila as an optimization problem. The goal is to give the most features. Every change must respect these constraints, in this order of importance:

1. RAM and flash memory, with the same weight. Xila must run on devices with as little as 256 KB of RAM, and the firmware must fit the flash memory of each supported board.
2. CPU time, a little less important than RAM and flash memory.
3. Security and stability, a little less important than CPU time.
4. Maintainability: a small code base, a consistent style and a clear structure.

When two constraints conflict, the higher one wins. When a change trades RAM for flash memory or flash memory for RAM, compare the measured bytes: the change is acceptable when the total decreases, unless a supported board then has too little of the resource that grows. A refactor that removes code but adds RAM or flash memory needs a measured reason before merge. Do not remove a security or stability check to save lines. Measure RAM and flash memory on a 32-bit target when a change adds shared, generic or async code.

## Localization catalogs

`mise run localization:lint` checks the catalogs. After a conflict in a catalog, keep the messages of both sides, then run `mise run localization:lint -- --fix` to sort the keys again.

## Releases

Applications version independently and release signed `.xpk` bundles under
`xila.<name>-vX.Y.Z`. Before 1.0, a breaking change bumps the minor version and
compatible changes bump the patch. Each bundle declares its minimum Xila
version as `major.minor`. Before Xila 1.0, the running and declared minor
versions must match. From 1.0 onward, the major versions must match and the
running minor must be at least the declared minor. Rebuild and republish all
bundles for each Xila 0.x minor release. The Wasm guest SDK follows the Xila
version.

See [the Xila release policy](https://github.com/xila-project/core/issues/276).

## Design decisions

Read `documentation/decisions/` before you change a design that a record covers, and add or supersede a record when you make a design choice.
