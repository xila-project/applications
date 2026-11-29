# 0003. Let each application own its launcher shortcut

- Status: Accepted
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
