# 0074. Keep rare shell states in blocks of their own

- Status: Proposed
- Date: 2026-12-25
- Source: Recorded ([Core issue 1353](https://github.com/xila-project/core/issues/1353))
- Crates: xila-command-line-shell
- Amends: [0048](0048-box-the-interactive-shell-command-line.md), which rejected boxing the built-in commands, `sudo` and the launch of an external command
- Review trigger: the allocation of a command fails on a board, or a change of the compiler changes how it stores the arguments of an async function

## Context

The shell keeps one future at the prompt and allocates a second one for each submitted line (decision 0048). Each future had the size of its largest state, and that state was rare:

- The launch of an external program needs 968 bytes. After the launch, the shell needs 16 bytes to wait for the program. It kept the 968 bytes for as long as the program ran.
- `sudo`, the setup of a pipeline and the largest built-in command set the size of each line, also of a line that used none of them.
- Tab completion set the size of the prompt.
- An async function that takes the standard streams by value stores the 272 bytes two times. `main`, `prepare` and `run_prepared` did this.

Decision 0048 rejected a block for each command because the poll function of `run_arguments` then had a stack frame of 944 bytes, against 36 bytes. That measurement no longer applies. At base `0ac5124` the frame has 2,080 bytes, and the dispatcher adds a frame of 1,904 bytes.

## Decision

- `start_user_command` allocates the future of the selected built-in command with its exact size. It is not an async function and it is not inlined. The compiler writes the future into the block, and the function has a stack frame of 20 bytes.
- `start_executable` allocates the launch of an external program, for a plain command and for `sudo`. The shell frees the block before it waits for the program.
- `sudo`, the setup of a pipeline and the tab completion each run in a block.
- `prepare` borrows the standard streams. `main` puts them in the shell before its future captures them. The first poll finds the task identifier and the working directory, because another task can create the future.
- The two output functions use `single_copy`, so the image has one copy of their code.

## Impact on the design priorities

Setup: measured on 2026-12-25 at base `0ac5124` with `tools/size_probe`, Rust 1.100.0, `thumbv7em-none-eabihf`, profile `release-embedded`. The feature sets are those of the boards in Platforms `eefe8cb`. Flash is `.text`, `.rodata` and `.data`. `-Zprint-type-sizes` gives the size of each future. No number comes from hardware. All values are in bytes.

| Value | WT32-SC01 Plus before | After | Nano 33 BLE before | After |
| --- | ---: | ---: | ---: | ---: |
| Flash | 313,946 | 311,014 | 235,460 | 233,676 |
| Static RAM | 84 | 84 | 84 | 84 |
| Shell at the prompt | 1,440 | 968 | 992 | 736 |
| Submitted line | 2,392 | 808 | 2,392 | 808 |
| Prompt and line while an external program runs | 3,832 | 1,776 | 3,384 | 1,544 |
| Same, during the launch | 3,832 | 2,744 | 3,384 | 2,512 |
| Same, while `cp` runs (largest built-in) | 3,832 | 2,696 | 3,384 | 2,464 |
| Same, during a launch by `sudo` (largest total) | 3,832 | 3,296 | 3,384 | 3,064 |
| Same, during the setup of a pipeline | 3,832 | 2,592 | 3,384 | 2,360 |
| Task of a pipeline stage | 1,856 | 1,024 | 1,856 | 1,024 |
| Task of a background job | 2,992 | 1,408 | 2,992 | 1,408 |
| Stack frames of the shell down to `cp` | 10,296 | 7,176 | 9,840 | 7,032 |

With `terminal-interrupt`, `wifi-command`, `time-zone-command` and `mqtt-command` added to the WT32-SC01 Plus set, the flash decreases from 354,266 to 351,942 bytes. The prompt decreases from 1,440 to 968 bytes, and the submitted line from 2,520 to 928 bytes. The largest total decreases from 3,960 to 3,424 bytes. The static RAM stays at 128 bytes.

- RAM: each state of the shell needs less. The table does not include the headers of the allocator, parsed words, the history or the task of the external program.
- CPU time: one more allocation for each built-in command and for each launch, two more for `sudo` and one for a pipeline or a tab completion. Time was not measured.
- Security and stability: no check changes. The largest contiguous block for a command decreases from 2,392 to 968 bytes. An allocation that fails still stops the system.

## Alternatives that were rejected

Each row starts at the same base and uses the feature set of the WT32-SC01 Plus. The total is the prompt, the line and the block for `cp`.

| Alternative | Flash | Total for `cp` |
| --- | ---: | ---: |
| A block for each built-in command only | -2,912 | +920 |
| A table of functions that return blocks | -2,336 | +920 |
| `single_copy` for each built-in command | +456 | 0 |
| No new block, but store the streams one time and use `single_copy` for the output functions | -904 | -1,024 |
| This decision | -2,932 | -1,136 |

A block for each built-in command alone does not make the line smaller, because `sudo` and the launch still set its size. The fourth alternative keeps 2,808 bytes while an external program runs.

## Consequences

A new built-in command changes only its own block. A new state in `run_arguments`, `run_pipeline` or `edit_command` is part of each line or prompt again, so a large and rare state needs its own block. A unit test compares the sizes of these futures.
