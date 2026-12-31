# 0043. Install native packages with the rules of WebAssembly packages

- Status: Accepted
- Date: 2026-12-12
- Source: Recorded ([Applications issue 283](https://github.com/xila-project/applications/issues/283))
- Crates: xila-package-application
- Review trigger: The registry accepts entries without review by the maintainer, for example from third-party developers ([package_manager issue 140](https://github.com/xila-project/package_manager/issues/140)), or Core executes native code in place from flash ([Core issue 689](https://github.com/xila-project/core/issues/689)).

## Context

The native C and Rust application templates build `.xpk` archives for native targets. The installer accepted only `wasm32-wasip1`. Native code runs with full trust and shares the kernel address space ([Core decision 0048](https://github.com/xila-project/core/blob/main/documentation/decisions/0048-native-trust.md)).

The registry trust chain has no field for the kind of a package. The maintainer decided on 2026-12-12 that no such field is needed ([package_manager issue 140](https://github.com/xila-project/package_manager/issues/140)). The repository key signs each registry entry with the package identifier, the developer key, the archive SHA-256 and size, and the target. The maintainer reviews every registry change. A signed entry with a native target is the authorization for that archive.

## Decision

Use the existing installer, with its signature checks and its transactions. Native packages follow the same rules as WebAssembly packages. The installer adds only a target rule, a compatibility check and one file mode:

1. A native package is a package whose target does not start with `wasm32-`. Every `wasm32-*` target is WebAssembly. The installer runs only `wasm32-wasip1` and refuses the other WebAssembly targets.
2. The installer accepts a native package when `xila_package_manifest::target_compatible` accepts its target for the target of the installer build. The Xila version of the package is its native binary interface version, so the existing version check applies.
3. The installer seals the files of the `executables` directory of a native package with the mode `0555`. The launcher requires the execute permission. A Wasm module stays at `0444`, because the Wasm runner reads it as data.

The checks run on the authenticated manifest before the installer writes the first payload file to the staging directory. A native package installs from a repository, from a local archive that the registry vouches for, with `--public-key` and with `--allow-untrusted`, exactly as a WebAssembly package does. The resolver selects the newest registry entry whose target is WebAssembly or compatible with the device.

The installer takes the target of native packages from the target of its own build (build script variable `TARGET`).

## Impact on the design priorities

- RAM: no static RAM. The check holds no new buffer. The sealing step allocates nothing new.
- Flash memory: +832 bytes on `thumbv7em-none-eabihf`. Measured on 2026-12-12 with a linked probe of the installer entry point, profile `release-embedded`, Rust 1.100.0, Clang 19.1.7. `.text` +672 and `.rodata` +160 bytes.
- CPU time: one extra target comparison per installation. Not measured.
- Security and stability: the trust chain is unchanged. A stolen developer key cannot publish native code alone, because the device also requires the archive hash in an entry that the repository key signed. `--allow-untrusted` does not authenticate a developer for any package, native or not.
- Maintainability: no second installer and no native-only trust rule. One compatibility function handles both kinds.

## Alternatives that were rejected

- Keep the Wasm-only check. The native templates would have no on-device path.
- Add a native grant to the signed registry data, or install native code only from a local archive that the administrator verifies with `--public-key`. A separate grant adds format and policy work for no additional guarantee while the maintainer reviews every registry entry. The package_manager issue 140 records the decision.
- Refuse `--allow-untrusted` for native packages. The installer then has a trust rule that exists for native packages only. The administrator who runs the command as root already decides to trust the archive.

## Consequences

- Revisit the decision when the registry accepts entries without review by the maintainer. A signed entry with a native target is then no longer a sufficient authorization.
- The installed file is a copy of the archive payload. If the payload format changes for execution in place ([Core issue 689](https://github.com/xila-project/core/issues/689)), the installer must change with it.
- Launching still needs a platform that registers the native loader (`native-dev` of Core).
- A native package that requests capabilities is refused like a Wasm package.
- Changed on 2026-12-26: a build that writes native programs to the code store refuses `--allow-untrusted` for a native package. [Record 0090](0090-install-native-programs-in-the-code-store.md) gives the reason.
- Changed on 2026-12-31: each build refuses `--allow-untrusted` for a package that is not WebAssembly, native or Python. A developer installs with `--public-key`. The rule uses 120 bytes of flash memory on `thumbv7em-none-eabihf`.

## References

- [Applications issue 283](https://github.com/xila-project/applications/issues/283)
- [Core issue 762](https://github.com/xila-project/core/issues/762)
- [package_manager issue 61](https://github.com/xila-project/package_manager/issues/61)
- [package_manager issue 140](https://github.com/xila-project/package_manager/issues/140)
