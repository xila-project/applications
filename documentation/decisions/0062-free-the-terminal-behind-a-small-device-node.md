# 0062. Free the terminal behind a small device node

- Status: Proposed
- Date: 2026-12-23
- Source: Recorded ([Issue 641](https://github.com/xila-project/applications/issues/641))
- Crates: xila-terminal
- Review trigger: Core lets the Virtual File System own a character device, or another application needs the same node

## Context

A static device node of the Virtual File System needs a `'static` value. Terminal leaked its complete state for this reason. A program can keep the device open after Terminal ends.

On a 32-bit target (`thumbv7em-none-eabihf`), the `Terminal` value has 500 bytes. Its command input and its input queue add at least 156 bytes of heap. Each launch kept these bytes until the next restart.

## Decision

- Terminal leaks a `TerminalDevice` node only. The node holds a reference counted pointer to the terminal.
- At the end of the application, the node drops this pointer. A call that runs at this moment holds its own pointer, so the terminal stays alive until the call ends.
- A call on a released node returns the same result as a call on a closed terminal: the end of the input, or a broken pipe.

## Impact on the design priorities

- RAM: the terminal of each launch keeps 8 bytes in one allocation, against at least 656 bytes in three allocations before. The device table of the Virtual File System also keeps an entry of 24 bytes for each launch, before and after this decision, because the removal of a device node does not remove its entry.
- Flash memory: about 570 bytes more in `xila-terminal`.
- CPU time: each device call takes a critical section and changes one reference count.
- Security and stability: the change uses no unsafe code.
- Maintainability: no change in Core.

## Alternatives that were rejected

- Let the Virtual File System own the device and free it at the last close. This removes the last 8 bytes, but it needs a new device item in Core. It frees the table entry only if Core also removes that entry.
- Reuse one static pool of terminals. A program of an earlier terminal can then write into a later one.
- Keep the leak. A user who opens Terminal often loses heap until the next restart.

## Consequences

Each launch still keeps 32 bytes on a 32-bit target: the node of 8 bytes and the table entry of 24 bytes. Only a change in Core can remove them.

## References

- [Issue 641](https://github.com/xila-project/applications/issues/641)
- [Issue 591](https://github.com/xila-project/applications/issues/591)
