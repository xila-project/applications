# 0073. Discard a pinned developer key only for a named package

- Status: Accepted
- Date: 2026-12-24
- Source: Recorded ([Issue 500](https://github.com/xila-project/applications/issues/500))
- Crates: xila-package-application
- Review trigger: package_manager can replace a pinned key with another key in one upgrade, or an interactive confirmation exists for package commands

## Context

A `--public-key` installation pins the developer key. A developer who lost that key cannot sign an upgrade or a rotation record. `package remove` and `package install` replace the pin, but they are two operations and they skip the version rule. `xila_package_manager::installation` has the mode `UpgradeDiscardingKey`. It accepts only an archive that is not authenticated, over a local installation.

## Decision

- The option `--discard-developer-key NAME` of `package upgrade` selects that mode. It needs `--allow-untrusted`.
- The option names the package. The installer compares the name with the manifest that it extracted, after all hashes are verified. So an archive that changes on disk cannot discard the pin of another package.
- The command shows the fingerprint of the discarded key and that the new installation pins no key.
- The option is behind the Cargo feature `discard-developer-key`, off by default.

## Impact on the design priorities

- RAM and flash: with the feature off, no code and no static data. With it, one option and its name in the package session. Not measured on a 32-bit target.
- Security: the publisher of the new archive is not authenticated, as for each `--allow-untrusted` installation. The command needs root.

## Alternatives that were rejected

- A flag without a value. The user would not name what loses its protection.
- A replacement of the old key with the key of `--public-key`. The mode of package_manager refuses an archive with a key that the old key does not authorize. It needs a change there first.
- A confirmation prompt. Package commands run without one, and scripts have no answer.

## Consequences

The installed package has no pinned key until the next `--public-key` upgrade, which needs a newer version. The approval of package services does not stay, because it needs a pinned key. No data format changes.

The option applies only to a WebAssembly package, because the installer refuses `--allow-untrusted` for each other package ([record 0043](0043-install-native-packages-like-webassembly-packages.md)). For a native or a Python package, remove the package and install it with `--public-key`.

## References

- [package_manager issue 143](https://github.com/xila-project/package_manager/issues/143)
