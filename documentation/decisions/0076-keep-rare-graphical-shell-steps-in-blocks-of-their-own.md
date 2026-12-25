# 0076. Keep rare graphical shell steps in blocks of their own

- Status: Proposed
- Date: 2026-12-25
- Source: Recorded ([Issue 547](https://github.com/xila-project/applications/issues/547))
- Crates: xila-graphical-shell, xila-settings
- Review trigger: the allocation of a step fails on a board, or a change of the compiler changes how it stores the arguments of an async function

## Context

The future of the graphical shell exists as long as the session. It had 3,296 bytes on the desktop, at the login and with the first boot assistant open. Steps that are rare or short set this size:

- The start had the largest state. The compiler stores the arguments of an async function two times, and the standard streams have 272 bytes. The shell also kept the streams after the start, but it never used them.
- The launch of an application has 1,160 bytes, the check of the login 864 bytes and the start of the desktop 696 bytes.

Between two steps, the shell only polls its state each 50 ms.

Issue 547 lists three options to decrease the flash memory of the first boot assistant ([decision 0052](0052-run-a-first-boot-assistant-after-the-first-account.md)). None had a measurement.

## Decision

- `main` is not an async function. It puts the start of the shell in a block and frees the block before the loop starts. The start closes the standard streams at its end.
- The launch of an application, the read of the shortcuts, the check of the login, the start of the desktop, the end of the assistant, the save of the time zone and the update of the status bar each run in a block. The code that runs in each loop stays in the future, so that the loop does not allocate.
- `FirstBootAssistant::run` takes the graphics lock one time for all queued events and the update of the step. The save of the time zone and the write of the marker can suspend, so they run without the lock.
- The assistant reads the network interfaces only up to the first Wi-Fi station.
- The desk inserts each shortcut in display order instead of a sort of the full list. The list has at most 32 entries.
- The layout and the login form take the lock one time where they took it two or three times in sequence.

## Impact on the design priorities

Setup: measured on 2026-12-25 at base `0ac5124` with a probe that links the graphical shell and Settings, Rust 1.100.0, `thumbv7em-none-eabihf`, profile `release-embedded`. The feature sets are those of the boards in Platforms `eb691d1`. Flash is `.text`, `.rodata` and `.data`. `-Zprint-type-sizes` gives the size of each future. No number comes from hardware or from an Xtensa build. All values are in bytes.

| Flash | Before | After | Difference |
| --- | ---: | ---: | ---: |
| WT32-SC01 Plus | 524,832 | 521,992 | -2,840 |
| WT32-SC01 Plus without the assistant | 518,616 | 516,272 | -2,344 |
| WT32-SC01 | 494,840 | 492,592 | -2,248 |
| WT32-SC01 without the assistant | 490,760 | 488,728 | -2,032 |

| Shell future and the blocks of the step | Before | After |
| --- | ---: | ---: |
| Desktop, login form or assistant, between two steps | 3,296 | 376 |
| Start of the shell | 3,296 | 3,000 |
| Launch of an application | 3,296 | 1,536 |
| Check of the login | 3,296 | 1,240 |
| Start of the desktop | 3,296 | 1,192 |
| Read of the shortcuts | 3,296 | 864 |
| Save of the time zone in the assistant | 3,296 | 824 |

- RAM: the static RAM stays at 1,284 bytes. The stack frame of the main poll function decreases from 4,680 to 3,712 bytes on the WT32-SC01 Plus. The sort of the shortcuts had one more frame of 2,008 bytes, which is gone. The table does not include the headers of the allocator, the widgets, or the heap blocks of the login, the desk, the home view, the assistant and the launched application. This decision does not change them.
- CPU time: one more allocation for each step, and one each 30 seconds for the status bar. Time was not measured.
- Security and stability: no check changes. The assistant holds the graphics lock for all queued events instead of one event at a time. It does not wait while it holds the lock. An allocation that fails still stops the system, but it can now occur at a step, for example at the launch of an application. Before, the shell reserved the memory of all steps at its start.

## Alternatives that were rejected

Each row adds one change to a version with the rows above it. The values are for the WT32-SC01 Plus. A decrease is negative.

| Change | Flash | Shell future | Result |
| --- | ---: | ---: | --- |
| Blocks for the rare steps | +384 | -2,920 | Kept |
| One lock for each run of the assistant (option 1) | -568 | 0 | Kept |
| Stop at the first Wi-Fi station (option 3) | -304 | 0 | Kept |
| Insertion in display order | -1,912 | 0 | Kept |
| One lock for the layout and for the login form, and no shared copy of the interface list | -440 | 0 | Kept |
| Log messages without the error (option 2) | +312 | 0 | Rejected |
| One shared copy of the wait for the lock, after option 2 | +672 | 0 | Rejected |
| A separate block for the launch future | +192 | 0 | Rejected |

Option 2 and the shared wait were measured before the insertion. The separate launch block was measured after it. The separate block for the launch also increases the largest use of the heap during a launch from 1,160 to 1,648 bytes.

## Consequences

A new state in the loop of the shell is part of its future for the whole session. A step that is large and rare needs its own block. A unit test limits the size of the future.

The assistant does not read the interfaces after the first Wi-Fi station. An error of such an interface no longer hides the Wi-Fi step, and the log no longer has a line for each interface when the assistant opens.
