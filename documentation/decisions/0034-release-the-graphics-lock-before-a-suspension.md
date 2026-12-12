# 0034. Release the graphics lock before an await that can suspend

- Status: Accepted
- Date: 2026-12-08
- Source: Recorded ([Issue 389](https://github.com/xila-project/applications/issues/389))
- Crates: xila-settings, xila-graphical-shell, xila-terminal, xila-file-manager, xila-wasm
- Review trigger: no destructor waits for the graphics lock with `task::block_on`, or Core provides a graphics lock that a destructor can safely wait for

## Context

Some destructors of native applications wait for the graphics lock with `task::block_on`. On a cooperative executor, that wait never ends if a suspended task of the same executor holds the lock. Core makes file operations under the graphics lock run without a yield (Core record 0360). Other awaits can still suspend, for example a contended asynchronous lock or a device that is not ready.

## Decision

1. Code that holds the graphics lock does not await a future that can suspend.
2. An application reads its data before it takes the lock to build widgets.
3. An event handler is synchronous. It records the work that can suspend. The work runs after the lock is released, before the next event.
4. Code that takes the lock again uses only objects that its own `OwnedWindow` holds. It copies values, such as the text of a form, before it releases the lock.
5. Code that needs two locks takes the other asynchronous lock before the graphics lock. Never wait for that other lock with `task::block_on`.
6. Settings serializes appearance saves with a static mutex. `Appearance::save` requires it, and the graphics lock no longer does it.

## Impact on the design priorities

Measured on 2026-12-08 for `thumbv7em-none-eabihf` with size optimization and link-time optimization.

- RAM: the Settings mutex adds 16 bytes of static RAM. The main future grows by 96 bytes in Settings, shrinks by 64 bytes in the graphical shell and does not change in Terminal.
- Flash memory: 1,348 bytes in Settings, 904 bytes in the graphical shell and 12 bytes in Terminal.
- CPU time: applications take the lock more often, once for each event or step.
- Security and stability: a suspended task of these applications no longer blocks the lock. Copies of passwords are cleared when they are dropped.
- Maintainability: each handler has a synchronous part and a pending part.

## Alternatives that were rejected

- Remove `task::block_on` from destructors. It needs an asynchronous `close` that every owner awaits, and it does not stop a suspended holder from blocking the screen.
- Rely on the Core yield suppression. It covers file operations only.

## Consequences

Widgets can receive input while pending work runs. The events stay in the window queue and the application handles them afterwards. Destructors still use `task::block_on`, so every new holder of the graphics lock must follow this record. Clippy reports graphics guards held across an await.

## References

- [Issue 389](https://github.com/xila-project/applications/issues/389)
- [Core record 0360](https://github.com/xila-project/core/blob/main/documentation/decisions/0360-yield-during-file-system-operations.md)
- [Core issue 1161](https://github.com/xila-project/core/issues/1161)
