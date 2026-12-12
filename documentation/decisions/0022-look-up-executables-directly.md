# 0022. Look up executables directly

- Status: Accepted
- Date: 2026-11-30
- Source: Recorded (https://github.com/xila-project/applications/issues/13)
- Crates: `xila-command-line-shell`
- Review trigger: profiling shows that virtual filesystem lookup limits shell performance

## Context

The shell scanned each search directory to find a command. Execution and
discovery applied different path and permission checks.

## Decision

Use one resolver for execution, `which`, `help COMMAND` and `sudo`. Use
the same metadata check for completion and the `help` command list.
Borrow the colon-separated entries of `PATH` and check one candidate per
entry. Ignore relative entries. Keep the first eligible executable in
directory order.

Rename the search variable from `Paths` to `PATH` in startup code and
scripts. Platforms renames the variable at all four startup sites when it
relocks Applications (xila-project/platforms#302).

## Impact on the design priorities

The shell keeps one candidate path in memory and does not allocate a list
of search directories. Each directory requires one candidate metadata
lookup. Core checks the executable format and launch permissions at start.
`sudo` requires the caller to be able to list the fixed search directory.
It checks executable permissions for the target user.

## Alternatives that were rejected

Scanning directories requires work proportional to the number of entries
even when the shell knows the exact name. A persistent index would use RAM
and need invalidation for filesystem, permission and environment changes.

## Consequences

Bare command names use only absolute directories listed in `PATH`. Use an
explicit relative path such as `./tool` to run a command in the current
directory without adding that directory to `PATH`.
