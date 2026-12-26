# 0003. Let each application own its launcher shortcut

- Status: Accepted. See the update below.
- Date: 2026-10-29
- Source: Recorded (https://github.com/xila-project/applications/pull/32, https://github.com/xila-project/applications/pull/34, https://github.com/xila-project/applications/issues/22)
- Crates: xila-wasm, xila-graphical-shell, xila-package-application
- Review trigger: the shortcut schema changes, or the launcher needs fields that only the signed manifest carries

## Context

Earlier Wasm guests exported an `__install` function and the runner had a `--install` option. So installing a guest executed guest code. The graphical Shell also kept launcher shortcuts in `/configuration/shared/applications/shortcuts`, separate from the package.

## Decision

Each WASI application owns its graphical Shell shortcut as `shortcut.json` next to its Rust sources at `executables/<app>/shortcut.json`. The package builder stages that file at the bundle root. It authenticates it through the signed SHA-256 inventory (package_manager record "Carry the launcher shortcut as an ordinary signed file"). The Shell scans `/applications/bundles/<package-id>/shortcut.json`. It resolves `@bundle/` paths against the installed bundle directory. It skips staging directories. The guest `__install` export and the runner's `--install` option are removed. Installing or discovering a bundle never executes guest code. A shortcut grants no trust or execution privilege. Installation trust is enforced separately.

## Impact on the design priorities

- RAM: the scan is bounded and reads one small file per bundle. No package manifest is parsed.
- Flash memory: one shortcut file per application, shipped inside the signed archive.
- CPU time: no guest code runs at install or discovery.
- Security and stability: the shortcut bytes are covered by the package signature. Launch never depends on unsigned metadata or guest execution.
- Maintainability: one source of truth for presentation (the shortcut) lives with the application sources. The signed manifest covers content.

## Alternatives that were rejected

- The guest `__install` hook and `wasm --install`: rejected because installation executed untrusted guest code.
- Shell-owned shortcuts in shared configuration: rejected because they duplicated package data and could drift from the installed bundle.

## Consequences

Installing a package updates the drawer on the next scan, without a duplicate shortcut. The shortcut schema lives at `schemas/shell-shortcut.schema.json` and is validated before packaging and by Shell tests.

## References

- [applications#22](https://github.com/xila-project/applications/issues/22)
- [applications#32](https://github.com/xila-project/applications/pull/32)
- [applications#34](https://github.com/xila-project/applications/pull/34)
- `documentation/shell-shortcuts.md`
- `executables/<app>/shortcut.json`


## Update for package format 3

A package can contain several descriptors. The Shell enumerates
`/applications/bundles/<package-id>/shortcuts/<name>.json`. The
`@bundle/` prefix still refers to the bundle root. The installed path
identifies each shortcut, so packages can use the same filename and entries
can have the same display name. The package installer checks the signed
inventory for a bundled WASI executable. See
[package_manager#33](https://github.com/xila-project/package_manager/issues/33).

The desk retains up to 32 shortcuts and creates widgets only for those
entries. It sorts by display name, then by shortcut path. This keeps the
number of widgets bounded across all desk pages. The Shell reads at most
2,048 descriptor bytes plus one byte to detect an overlong file.

## Update for package capabilities

A shortcut of a bundle starts a program of its bundle, or
`/applications/executables/wasm` with a program of its bundle as the first
argument. The Shell refuses each other command. A package could otherwise start
the runner with `--developer-mode`, or a program with more access than its
manifest names. Shortcuts in `/configuration/shared` can start each program,
because only root writes them. See
[core#1050](https://github.com/xila-project/core/issues/1050).
