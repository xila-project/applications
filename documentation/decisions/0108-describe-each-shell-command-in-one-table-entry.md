# 0108. Describe each shell command in one table entry

- Status: Accepted
- Date: 2026-12-29
- Source: Recorded ([Workspace issue 21](https://github.com/xila-project/workspace/issues/21), item 24)
- Crates: xila-command-line-shell
- Amends: [0074](0074-keep-rare-shell-states-in-blocks-of-their-own.md), which rejected a table of functions that return blocks
- Review trigger: the flash of a board becomes the limit, or a command needs a value that the functions of the table do not receive

## Context

A new built-in command needed changes at five places: an empty structure with the trait `UserCommand`, a variant of an enumeration, an entry in a table with the name and the help, an arm in the match that started the command, and sometimes an arm in the list of the commands that handle a stop request. Most of the 43 implementations of the trait only called another function.

Decision 0074 measured a table of functions that return blocks. It needed 576 bytes of flash more than one match. The match stayed.

## Decision

- `BUILTINS` in `commands/mod.rs` has one entry for each built-in command: the name, the help and the function that starts the command. `help`, `which`, the completion, `sudo` and the execution read this table.
- The function of an entry allocates the future of its command with its exact size, as `start_user_command` did. Each command thus still has a block of its own.
- An entry made with `Builtin::handling_stop_request` handles a stop request itself. A comment at the entry gives the reason. The rules of decision [0105](0105-stop-each-shell-command-at-one-place.md) do not change. The function `dispatch_user_command` of that decision is now `dispatch`.
- `sudo`, `passwd`, `id` and `groups` have a variant of their own, because the shell runs them without `dispatch`.
- A command is a function. The trait and the empty structures do not exist.
- The table is plain Rust. No macro builds it.

## Impact on the design priorities

Setup: measured on 2026-12-29 at base `72f0ab8d` with `tools/size_probe`, Rust 1.100.0, profile `release-embedded`. For `xtensa-esp32s3-none-elf`, a copy of the probe has the interrupt instructions of this processor. Flash is `.text`, `.rodata` and `.data`. No number comes from hardware. All values are in bytes.

| Features | Cortex-M before | After | Xtensa before | After |
| --- | ---: | ---: | ---: | ---: |
| None | 215,952 | 214,356 | 264,757 | 261,981 |
| Default | 357,190 | 354,362 | 449,451 | 445,311 |
| Default and the other commands | 407,594 | 404,610 | 517,455 | 513,211 |

- Flash: the table alone costs 644, 1,156 and 1,256 bytes on Cortex-M, because each entry has its own function and is 4 bytes larger. About 500 bytes of this cost come and go with small changes of the code: the compiler then inlines `JoinHandle::join`, which the table does not use, or not. The gain in the table above is thus approximate. The removal of the trait saves more than the table costs, because each command had one future inside another one.
- RAM: the static RAM does not change. The block of each command is 8 to 24 bytes smaller on Cortex-M. The block of `sudo` is 8 bytes larger, and the shell keeps a copy of the search path while `sudo` runs. The futures of a line and of the prompt do not change.
- CPU time: one indirect call replaces one jump table. Time was not measured.
- Maintainability: about 1,300 lines less, tests included. A command that a Cargo feature removes needs one `cfg` at its module and one at its entry.

## Alternatives that were rejected

- Keep the enumeration and the match, and remove only the trait. It is 644 to 1,256 bytes smaller on Cortex-M, but a new command still needs changes at three places.
- A macro that writes the enumeration, the table and the match. A new contributor must read the macro before the table.

## Consequences

A new command needs its module and one entry. The order of the entries is the order of `help`.
