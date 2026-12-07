# 0012. Upgrade, remove and recover packages through journaled transactions

- Status: Accepted. Authorization rule superseded by [0026](0026-require-root-for-system-changes.md).
- Date: 2026-11-22
- Source: Recorded (https://github.com/xila-project/applications/pull/166)
- Crates: xila-package-application
- Review trigger: the virtual file system gains multi-file atomic commits, or a crash test finds a gap

## Context

The first installer (record 0004) could only install and refused already installed packages. Devices need upgrade and removal. A crash or power loss in the middle of a multi-file operation must never leave a half-installed package that the launcher can start.

## Decision

The installer drives package_manager's crash-consistent installation transactions (`xila_package_manager::installation`, package_manager record 0018 of that repository). The journal is `/configuration/system/packages/transaction.json`. Only single renames inside `/applications/bundles/` change what is installed. `package upgrade NAME|ARCHIVE` needs a strictly higher version from the recorded repository (or another archive for a local package). It moves the old bundle to `.previous-<name>`, activates the new one, then deletes the old one. So files the new version no longer ships disappear. `package remove NAME` deletes the bundle and its origin. Every command that changes packages first finishes or undoes an interrupted operation and deletes abandoned `.incoming-*`, `.previous-*`, `.removing-*` and `.download-*` entries. `package recover` does only that, and `package list` warns when an operation is pending. User data outside the bundles directory is never touched. Root and members of the `administrator` group may change packages. The task checks the invoking user and its parent task, runs as root for the operation, then restores its identity. So a set-user-ID mount cannot let other users in.

## Impact on the design priorities

- RAM: the journal is one small record. No package copy is held.
- Flash memory: one journal file plus the staging directories of one operation.
- CPU time: one extra journal write and read per operation. Not measured.
- Security and stability: an interrupted upgrade always leaves the old or the new version, never a mix. Exhaustive interruption tests (29 install, 45 remove and 99 upgrade crash points, with recovery itself interrupted) run in package_manager#74.
- Maintainability: recovery is idempotent and runs before every package command. So one path serves install, upgrade, remove and download.

## Alternatives that were rejected

- Best-effort changes with a cleanup on next boot: rejected. A crash could leave an activated but unverified executable.
- Refusing upgrades while a package is installed: rejected. Devices need updates from the recorded repository.

## Consequences

Updates only come from the repository the package was installed from. So adding a repository cannot replace an installed package. The on-device CLI gained `upgrade`, `remove`, `recover`, `info` and `search` (pull request #171) on top of the same verifier.

## References

- [applications#166](https://github.com/xila-project/applications/pull/166)
- [applications#171](https://github.com/xila-project/applications/pull/171)
- `executables/package/src/privilege.rs`
- `executables/package/README.md`
