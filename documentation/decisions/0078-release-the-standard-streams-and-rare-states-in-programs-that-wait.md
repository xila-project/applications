# 0078. Release the standard streams and rare states in programs that wait

- Status: Proposed
- Date: 2026-12-25
- Source: Recorded ([Core issue 1353](https://github.com/xila-project/core/issues/1353))
- Crates: xila-activity, xila-file-manager, xila-settings, xila-terminal
- Review trigger: a program with a window must read or write its standard streams, or a change of the compiler changes how it stores the arguments of an async function

## Context

A program with a window waits for events most of its life, and several such programs are open at the same time. The system allocates the full future of a program at its start and frees it at its end. The largest step thus sets the memory that a waiting program holds.

A probe measured the future of each program. Two causes had the largest cost:

- The compiler stores the arguments of an async function two times. The standard streams have 272 bytes, so each program held 544 bytes for them. Activity, the file manager and Settings never use the streams. The terminal writes one line to its error stream when it fails.
- Rare steps had a large state: the launch of the shell in the terminal (968 bytes), the work of a Settings tab (728 bytes), the read of the network interfaces (344 bytes) and the count of the devices in Activity (304 bytes).

## Decision

- The entry function of Activity, the file manager and Settings gives only the context to the future. The streams close at the start of the program.
- The entry function of the terminal is not an async function. It keeps only the error stream.
- The rare steps above run in a heap block of their own, which is free at the end of the step. The construction of Settings and the removal of the device node of the terminal also have such a block.
- The code that runs in each loop stays in the future, so that a wait does not allocate.

## Impact on the design priorities

Setup: measured on 2026-12-25 at base `38960f4` with a probe that links the executables of the WT32-SC01 Plus, Rust 1.100.0, `thumbv7em-none-eabihf`, profile `release-embedded`. `-Zprint-type-sizes` gives the size of each future. No number comes from hardware or from an Xtensa build. All values are in bytes.

| Future of a waiting program | Before | After | Difference |
| --- | ---: | ---: | ---: |
| Activity | 2,624 | 1,904 | -720 |
| File manager | 680 | 140 | -540 |
| Settings | 1,720 | 520 | -1,200 |
| Terminal | 1,616 | 280 | -1,336 |
| All four open | 6,640 | 2,844 | -3,796 |

| Flash of the code of each program | Difference | With the RAM |
| --- | ---: | ---: |
| Activity | -74 | -794 |
| File manager | +22 | -518 |
| Settings | +190 | -1,010 |
| Terminal | +58 | -1,278 |
| All four | +196 | -3,600 |

- Flash memory: the four programs have 196 bytes more code. The image of the probe grows by 632 bytes, from 1,179,744 to 1,180,376. The other 436 bytes are not in the code of the four programs. Most of them are code of the probe and of other programs that the compiler placed differently. The static RAM stays at 1,436. The total decreases for each program with its own code. With the full image of the probe, it increases by 92 bytes when only the file manager is open. The size report of Platforms must confirm the result for a firmware.
- RAM of a step: the future and the block of a step together stay below the previous size of the future. The start of the terminal needs 1,272 bytes instead of 1,616. The table does not include the headers of the allocator, the widgets or the task of Core.
- CPU time: one more allocation for each rare step. Activity counts the devices each 5 seconds, and Settings reads the interfaces each 30 seconds. Time was not measured.
- Security and stability: no check changes. An allocation that fails still stops the system, but it can now occur at a rare step. Before, the program reserved the memory at its start.

## Alternatives that were rejected

- One block for the work of all Settings tabs, with a test that tells if a tab has work. Without the block for the construction, it has 16 bytes less flash memory, but the future of Settings has 848 bytes instead of 520. It also needs one more function in each tab.
- The full set of streams in a block. It keeps 272 bytes that no program uses.
- A smaller list in the sampler of Activity, which has 1,424 bytes. It changes what the user sees.

## Consequences

A program with a window that must write to its streams has to keep the stream that it needs, not the full set. A native caller that gives its only write end of a pipe to Activity, the file manager or Settings gets the end of the stream at the start of the program, not at its end. The terminal closes its input and output in the same way, but keeps its error stream. A pipeline of the command shell does not change, because the shell keeps its own streams until the program ends.

A unit test of each program limits the size of its future.
