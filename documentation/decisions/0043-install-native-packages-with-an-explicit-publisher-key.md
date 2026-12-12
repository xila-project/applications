# 0043. Install native packages only with an explicit publisher key

- Status: Accepted
- Date: 2026-12-12
- Source: Recorded ([Applications issue 283](https://github.com/xila-project/applications/issues/283))
- Crates: xila-package-application
- Review trigger: The registry trust chain authorizes native code ([package_manager issue 140](https://github.com/xila-project/package_manager/issues/140)), or Core executes native code in place from flash ([Core issue 689](https://github.com/xila-project/core/issues/689)).

## Context

The native C and Rust application templates build `.xpk` archives for native targets. The installer accepted only `wasm32-wasip1`. Native code runs with full trust and shares the kernel address space ([Core decision 0048](https://github.com/xila-project/core/blob/main/documentation/decisions/0048-native-trust.md)). Therefore an installer must know who vouches for the code before it installs the code.

On 2026-12-12, the registry trust chain of package_manager had no authorization for native code. Package_manager pull request 71 added a native grant to developer keys. Pull request 95 removed developer keys and the grant. A registry entry now pins one package key. Nothing signed by the repository key or the root key says that this key may ship native code ([package_manager issue 140](https://github.com/xila-project/package_manager/issues/140)).

## Decision

Use the existing installer, with its signature checks and its transactions. Add three rules for native packages:

1. A native package is a package whose target is not `wasm32-wasip1`. The installer accepts it when `xila_package_manifest::target_compatible` accepts its target for the target of the installer build. The Xila version of the package is its native binary interface version, so the existing version check applies.
2. The installer refuses a native package from a repository and without a signature. It accepts a native package only from a local archive that the administrator verifies with `--public-key`. The administrator, who runs the command as root, decides to trust the key.
3. The check runs on the authenticated manifest before the installer writes the first payload file to the staging directory.

The installer seals the files of the `executables` directory of a native package with the mode `0555`. The launcher requires the execute permission. A Wasm module stays at `0444`, because the Wasm runner reads it as data.

The installer takes the target of native packages from the target of its own build (build script variable `TARGET`).

## Impact on the design priorities

- RAM: no static RAM. The check holds no new buffer. The sealing step allocates one path string.
- Flash memory: +1,376 bytes on `thumbv7em-none-eabihf`. Measured on 2026-12-12 with a linked probe of the installer entry point, profile `release-embedded`, Rust 1.100.0, Clang 19.1.7. `.text` +1,080 and `.rodata` +296 bytes.
- CPU time: one extra target comparison per installation. Not measured.
- Security and stability: native code installs only with a key that the administrator names. The registry cannot install it. The target check runs after the installer verifies the manifest signature.
- Maintainability: no second installer. One compatibility function handles both kinds.

## Alternatives that were rejected

- Keep the Wasm-only check. The native templates would have no on-device path.
- Install native packages from a repository on the signature of the package key alone. The registry would then install native code for every publisher without an explicit grant.
- Add the native grant to Applications. The grant belongs to the trust chain in package_manager.
- Add `--allow-untrusted` for native packages. Hashes do not authenticate a publisher, and native code has full trust.

## Consequences

- Packages for a native target cannot be installed from a repository until package_manager can authorize them. The installer refuses them before the download.
- The installed file is a copy of the archive payload. If the payload format changes for execution in place ([Core issue 689](https://github.com/xila-project/core/issues/689)), the installer must change with it.
- Launching still needs a platform that registers the native loader (`native-dev` of Core).
- A native package that requests capabilities is refused like a Wasm package.

## References

- [Applications issue 283](https://github.com/xila-project/applications/issues/283)
- [Core issue 762](https://github.com/xila-project/core/issues/762)
- [package_manager issue 61](https://github.com/xila-project/package_manager/issues/61)
- [package_manager issue 140](https://github.com/xila-project/package_manager/issues/140)
