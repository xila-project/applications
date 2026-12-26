# 0080. Cancel a long file action from its dialog

- Status: Proposed
- Date: 2026-12-25
- Source: Recorded ([Issue 551](https://github.com/xila-project/applications/issues/551))
- Crates: xila-file-manager
- Review trigger: a board shows that a user needs the close of the window before the incomplete copy is removed, or that a power loss leaves a partial file that causes a problem

## Context

A deletion, a copy or a move of a large tree takes a long time. The File Manager runs it in the task of its window. It showed nothing, and the close of the window waited for the end.

## Decision

- The operation and its dialog run in the same task. The operation yields between entries and between blocks of 1 KiB, and it reads a cancel flag there.
- After a quarter of a second, a modal dialog with a Cancel button shows the operation, the number of complete entries and the copied size. A shorter operation creates no widget.
- The button of the dialog, the close of the dialog, the close of the window and a stop request set the flag.
- A copy that stops removes the incomplete file first, then the other entries that it created. This removal cannot be cancelled. The window closes after it.
- A deletion that stops keeps the remaining entries. A move to another file system that stops during the removal of the source keeps the complete copy.
- Each stage of an operation has its own counters: copied entries, copied bytes and removed entries. A counter only grows, and the dialog reads it four times each second.
- The deletion of a directory with content shows the number of removed entries at its end, also when it stops.
- The copy still writes directly to the destination name (decision of issue 530). A power loss can leave a partial file.

## Impact on the design priorities

- RAM: no second copy of the tree and no new buffer. The dialog exists only during a long operation.
- Flash: all code except one condition in `handle_events` is behind the `file-actions` Cargo feature.
- CPU time: the dialog task wakes four times each second.
- Security and stability: a failed or cancelled copy does not leave a file that looks complete, unless the removal fails. Then a dialog says that a part remains.

## Alternatives that were rejected

- A count of the tree before the operation, for a percentage: it reads the complete tree two times.
- A check for the close request only: the user cannot see the operation and cannot stop it without the loss of the window.
- A close of the window before the removal of the incomplete copy: the task must outlive its window.
- A temporary name and a rename for each file: more flash, and issue 530 rejected it.

## Consequences

A new long operation of the File Manager must take a cancel point in its loop. The removal of a large incomplete copy delays the close of the window.
