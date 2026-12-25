# 0079. Keep the withdrawn versions in the repository state

- Status: Proposed
- Date: 2026-12-25
- Source: Recorded (https://github.com/xila-project/package_manager/issues/169)
- Crates: xila-package-application
- Review trigger: the split index (package_manager issue 110) lands, or a task synchronizes the repositories without a command

## Context

The signed index can withdraw a version with a reason. The package library refuses to install such a version. An installed one stays, so the user needs a warning. `package list` uses no network and needs no root privileges.

## Decision

- The state of each repository gets the optional list `withdrawn`. It has the name, the version and the reason for each installed package of this repository with a withdrawn version.
- The installer calculates the list when it accepts a new index version. It writes the list together with this version, so no additional write to the flash memory occurs. An index without a withdrawal reads no origin record.
- `package list` compares the list with the origin records. It ignores a version that was replaced.
- The list has at most 32 versions. The state then stays below the limit of the file.
- The format version of the state stays 1. An old system ignores the list. A new system reads an old state as a state without a withdrawal. A new format version would make each device refuse its saved state. The user would then add the repository again, and the device would lose its saved index version, which protects it from an old index.
- `upgrade --all` and the count of upgrades report a package without a permitted version as kept, not as failed.

## Impact on the design priorities

- RAM and flash: not measured. The list is in memory only during a command.
- Security and stability: the refusal does not depend on the list. A device without a new index shows no warning.

## Alternatives that were rejected

- A download of the index in `package list`. The command would need a network and up to 256 KiB of memory.
- All withdrawn versions of the index in the state. Its size would not depend on the installed packages.
- A Cargo feature for the warning. A user of a small board would not know about an unsafe version.

## Consequences

A device shows the warning only after a command that saves an index. With an old state and an index that did not change, the warning appears after the next index version.
