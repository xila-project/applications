# 0036. Build released guests with a standard library for size and abort on panic

- Status: Accepted
- Date: 2026-12-08
- Source: Recorded ([Issue 396](https://github.com/xila-project/applications/issues/396))
- Crates: xila-calculator, xila-clock, xila-weather, xila-pixel-painter, xila-text-editor, xila-synth, xila-digits, xila-dashboard, xila-home-assistant, xila-shortcuts
- Review trigger: Rust stabilizes `build-std` and the `immediate-abort` panic strategy, the pinned Rust version changes, or the lack of a panic message blocks the diagnosis of a fault in a released guest

## Context

Each WebAssembly guest contains its own copy of the Rust standard library, the C library and the allocator. In the seven guests that the board images seed, this runtime was 298 KB of 492 KB of code. The storage partition holds these files, and the host reads a whole module into RAM when it loads it.

The prebuilt standard library of `wasm32-wasip1` is optimized for speed and formats panic messages. To rebuild it, Cargo and the compiler need unstable options: `-Zbuild-std`, `-Zbuild-std-features` and `-Cpanic=immediate-abort`. Xila pins Rust 1.97.0.

## Decision

1. `mise run build:applications` rebuilds `std` and `panic_abort` with the `optimize_for_size` feature and compiles the guests with `-Cpanic=immediate-abort`. CI runs this task, and the signed bundles contain its output.
2. The task sets `RUSTC_BOOTSTRAP=1` for its one `cargo build` command, so the pinned Rust 1.97.0 toolchain accepts the unstable options. The toolchain needs the `rust-src` component. No other build sets this variable.
3. The task sets `RUSTFLAGS`. It replaces flags that the caller or a user configuration sets.
4. A released guest traps on panic without a message and without a location. The host reports the trap.
5. A plain `cargo build` with the same profile stays on stable Rust and keeps the panic messages. Developers use it to diagnose a panic.

## Impact on the design priorities

Measured on 2026-12-08 with Rust 1.97.0 and `wasm-opt` 133. The sizes are the optimized `.wasm` files.

- RAM: the host reads a smaller module when it loads a guest, and translates less code. Device RAM was not measured.
- Flash memory: the seven seeded guests drop from 692,644 to 511,722 bytes (26 percent). All ten guests drop from 1,211,249 to 918,339 bytes (24 percent).
- CPU time: not measured. `optimize_for_size` selects smaller algorithms in the standard library, for example for sorting and number formatting.
- Security and stability: a released guest no longer contains source paths. A panic reports less. The build depends on unstable options of one pinned compiler.
- Maintainability: the options are in one command. A change of the Rust version must check them again.

## Alternatives that were rejected

- The pinned nightly of the native executables (`nightly-2026-10-12`, core#687). It adds a second compiler version to the guest build. The released guests would then come from another compiler than the one that checks and tests them.
- Only `build-std` with `optimize_for_size`. It keeps the panic messages and saves 31,880 bytes (4.6 percent) instead of 180,922 bytes.
- `opt-level = "z"` on top. It saves 3,146 bytes more over the seven guests and can slow the guests. Record 0014 keeps `"s"`.
- A `[unstable]` table in `.cargo/config.toml` or a `cargo-features` entry in `Cargo.toml`. Both apply to every build, so every build would need an unstable toolchain.
- A smaller allocator or a guest SDK without `std`. Both are larger changes and are not measured (issue 396).

## Consequences

This record supersedes the rejection of `-Z build-std` in record 0014. The rest of record 0014 stays.

The host tests build their guests with a plain `cargo build`, so they do not run the released modules. A panic in a released guest and a trap from another `unreachable` instruction give the same report. Third-party guests and the Platforms guest build do not use these options.

## References

- [Issue 396](https://github.com/xila-project/applications/issues/396)
- [Record 0014](0014-size-profile-and-wasm-opt.md)
- [core#687](https://github.com/xila-project/core/issues/687)
- `mise.toml` (`build:applications`)
- `executables/wasm/README.md` section "Guest builds"
