# 0017. The package front end also provides the read-only info and search commands

- Status: Accepted
- Date: 2026-11-22
- Source: Recorded (https://github.com/xila-project/applications/issues/18, https://github.com/xila-project/applications/pull/171, https://github.com/xila-project/package_manager/pull/80)
- Crates: xila-package-application
- Review trigger: a second package command line appears, or the registry index layout is parsed outside package_manager

## Context

Issue applications#18 proposed an optional native `pkg` command line for local and repository package operations. Record 0004 keeps one front end: the `package` executable, which a platform may also mount under the name `pkg`. That executable still lacked the read-only repository operations that such a command line needs.

## Decision

- `package info NAME` describes an installed package offline, from the manifest verified at installation.
- When the package is not installed, or a version or repository is given, it describes the newest compatible registry entry instead.
- `package search [QUERY]` lists the packages of each repository's signed index whose name contains the query. It fetches no registry entry (pull request #171).
- Both are read-only commands of the same `package` executable (record 0004). They change no package and need no extra process.
- Index name listing uses `index_packages` and `index_versions` of package_manager, so this repository never parses the registry layout.
- A repository that cannot be checked is reported and skipped; the command fails only when no repository has the package.

## Impact on the design priorities

- RAM: no extra process or code path; the lookups run in the same executable. Not measured.
- Flash memory: no second command line.
- CPU time: one signed index read per repository; not measured.
- Security and stability: the lookups authenticate registry entries from the root key, like install does. They use a read-only persistence mode, so they write no repository configuration.
- Maintainability: package logic keeps one owner (package_manager) and one on-device front end.

## Alternatives that were rejected

- A separate `pkg` executable with its own logic: rejected in record 0004 and issue applications#18 because it would duplicate verification and trust decisions.
- Parsing the registry index layout in Applications: rejected because the layout stays owned by package_manager.

## Consequences

- `pkg` stays a mount name only; new package commands are added to `package` and package_manager, never re-implemented.

## References

- [applications#18](https://github.com/xila-project/applications/issues/18)
- [applications#171](https://github.com/xila-project/applications/pull/171)
- [package_manager#80](https://github.com/xila-project/package_manager/pull/80)
- `executables/package/src/information.rs`, `executables/package/src/repository.rs`
