# 0033. Wait for window events and signals without polling

- Status: Accepted. Single delay for an absolute `CLOCK_REALTIME` deadline superseded by [0058](0058-check-the-realtime-clock-every-second.md).
- Date: 2026-12-07
- Source: Recorded ([Issue 358](https://github.com/xila-project/applications/issues/358))
- Crates: xila-wasm, xila-calculator, xila-clock, xila-dashboard, xila-digits, xila-home-assistant, xila-pixel-painter, xila-shortcuts, xila-synth, xila-text-editor, xila-weather
- Review trigger: an idle WebAssembly application wakes periodically without a pending timer, file picker, or audio stream, or misses a stop or termination request

## Context

WebAssembly guests previously polled `window_pop_event` and slept between 2 and 100 milliseconds. An idle Calculator made 100 graphics calls and 100 host `poll_oneoff` wakeups per second. In addition, `wait_for_operation` and `ClockPoll` capped host waits at 50 milliseconds (`POLL_SLEEP_LIMIT`) so the host could check task termination signals and `ExecutionControl`.

## Decision

Adopt graphics ABI minor version `1.1` from Core (`window_wait_event` and `register_event_waker`) and Core's signal-waking task manager:

1. Add `PendingCall::WindowWaitEvent` to the Wasmi host executor. When `window_wait_event` is called with a non-zero timeout and no event is queued, the host acquires the graphics lock only to call `register_event_waker`, releases the lock, and suspends with `task::wait_for_wake(deadline)`.
2. Add an `AtomicWaker` to `ExecutionControl` so `ExecutionControl::request_stop()` wakes any waiting guest immediately.
3. Remove the 50-millisecond `POLL_SLEEP_LIMIT` cap on embedded and browser targets (`not(any(target_os = "linux", target_os = "macos", target_os = "windows"))`); task signals and `ExecutionControl` wake the host task directly. On standard native hosts (`linux`, `macos`, `windows`), cap waits in `wait_for_operation`, `ClockPoll`, and `WindowWaitEvent` at 100 milliseconds (`SHUTDOWN_POLL_INTERVAL`) so `request_shutdown()` from a signal handler still stops waiting guests within 0.1 seconds while halving idle host wakeups compared to 50 milliseconds.
4. Expose `WAIT_WITHOUT_TIME_LIMIT`, `wait_window_event`, and `wait_for_window_event` in `xila-wasm`'s guest graphics API, and update all ten graphical guests to wait for events up to their next scheduled deadline (or without limit when idle).

## Impact on the design priorities

- RAM: `embassy_sync::waitqueue::AtomicWaker` inside `ExecutionControl` holds an `Option<Waker>` (8 bytes on a 32-bit target); no per-guest allocation.
- Flash memory: one `PendingCall` variant and guest helper; guests drop polling sleep calls where idle.
- CPU time: an idle Calculator guest drops from 100 graphics calls and 100 host wakeups per second to 0 while waiting for events on devices.
- Security and stability: the graphics lock is never held across a wait, and guests check at startup that the host provides graphics minor 1 or newer (`require_graphics(GUEST_MINIMUM_MINOR, ...)` with `GUEST_MINIMUM_MINOR = 1`).
- Maintainability: pure event-driven guests use one helper, and periodic guests compute their remaining delay explicitly.

## Alternatives that were rejected

- Keeping a 50-millisecond host poll cap for `ClockPoll` and `wait_for_operation` on all targets: leaves 20 host wakeups per second for every idle guest on devices.
- Waking the executor directly from `request_shutdown()`: POSIX signal handlers cannot safely wake arbitrary async executors across targets.
- Keeping `window_pop_event` with a shared sleep interval in guests: leaves idle CPU wakeups and delays input.

## Consequences

Every graphical guest rebuilt against this ABI requires Core graphics interface `1.1` or newer at startup (`require_graphics(GUEST_MINIMUM_MINOR, ...)`). On an older host, `require_graphics` returns status 4 (`Unsupported`) and the guest exits before it opens a window. Guests that open the file picker (`pixel_painter`, `text_editor`, `home_assistant`), run audio streams (`clock` while ringing, `synth` while audio is open), or refresh on a timer (`clock`, `dashboard`, `home_assistant`, `shortcuts`) pass their next deadline as the wait timeout.

Absolute `CLOCK_REALTIME` subscriptions in `poll_oneoff` compute a monotonic delay once before sleeping and no longer observe a forward wall-clock step (for example from network time synchronization) until that computed delay ends; waking `CLOCK_REALTIME` waiters when the wall clock changes is tracked in [Issue 380](https://github.com/xila-project/applications/issues/380).

## References

- [Issue 358](https://github.com/xila-project/applications/issues/358)
- [Issue 380](https://github.com/xila-project/applications/issues/380)
- [Core record 0357](https://github.com/xila-project/core/blob/main/documentation/decisions/0357-wait-for-window-event-and-signal-wakeup.md)
- [0002. Keep the Wasm runtime and the guest API in Applications](0002-wasm-runtime-and-guest-api-in-applications.md)
