# 0038. Separate window notifications from shutdown checks

- Status: Accepted
- Date: 2026-12-08
- Source: Recorded ([Issue 392](https://github.com/xila-project/applications/issues/392))
- Crates: xila-wasm
- Review trigger: Core can report the source of a wake or the host can wake a task safely from a shutdown signal handler.

## Context

Record 0033 sets a 100 millisecond shutdown check interval for Linux, macOS and Windows. Each check also took the graphics lock while a guest waited for a window event. The task wait reports that the task woke, so an event can arrive at the same time as the shutdown timer expires.

## Decision

On desktop, register a separate window waker that records the notification and wakes the waiting task. Check for cancellation after the shutdown timer or any unrelated wake. Take the graphics lock again after a window notification or when the guest deadline expires. At the deadline, check for a queued event before reporting a timeout.

## Impact on the design priorities

- RAM: one reference-counted notification per pending graphics wait on desktop. The window keeps a reference until it replaces the waker or closes.
- Flash memory: the desktop-only code adds no instructions to embedded or browser builds.
- CPU time: an idle window wait continues to check shutdown every 100 milliseconds and takes the graphics lock zero times for those checks.
- Security and stability: the shutdown handler still writes only an atomic flag. A signal, an explicit stop request or a window notification can still wake the task. The task waits outside the graphics lock.
- Maintainability: the runtime keeps the Core task wait and the existing window registration interface.

## Alternatives that were rejected

- Skip the graphics check when the shutdown timer expires. This can miss a window notification that arrives on the same wake.
- Keep taking the graphics lock for each shutdown check. This adds periodic work while the window is idle.

## Consequences

The shutdown check interval and guest deadlines stay the same. A guest with no window deadline still wakes up to check shutdown on desktop.
