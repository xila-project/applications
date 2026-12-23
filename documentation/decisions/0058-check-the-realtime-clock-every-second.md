# 0058. Check an absolute real-time deadline every second

- Status: Accepted
- Date: 2026-12-23
- Source: Recorded ([Issue 380](https://github.com/xila-project/applications/issues/380))
- Crates: xila-wasm
- Review trigger: `time::Manager` in Core can wake more than one waiter, or a guest waits for a long time on an absolute `CLOCK_REALTIME` deadline on a battery-powered board

## Context

Record 0033 removed the periodic wake of a waiting guest. `poll_oneoff` then converts an absolute `CLOCK_REALTIME` deadline to a monotonic delay once. If the network or the user sets the clock forward during the wait, the guest sleeps until the old delay ends.

A relative `CLOCK_REALTIME` timeout had a related defect. The host converted it to an absolute real-time deadline, so a change of the clock changed its duration. It also failed with `EIO` while the real-time clock was not valid.

## Decision

- A poll with an absolute `CLOCK_REALTIME` deadline sleeps for at most one second. Then it reads the clocks again.
- A relative timeout always uses the monotonic clock, whichever clock the guest names. This is the behaviour of POSIX `clock_nanosleep`.
- Other polls sleep until their deadline, as record 0033 decides.

## Impact on the design priorities

- RAM: no static data and no field in the guest state.
- Flash memory: one comparison in the poll loop.
- CPU time: one wake each second, only during a wait on an absolute `CLOCK_REALTIME` deadline. The Rust standard library sleeps with a relative timeout, so the graphical applications do not wake.
- Security and stability: a deadline on the wall clock is late by at most one second after a change of the clock.
- Maintainability: no change in Core.

## Alternatives that were rejected

- Wake the waiting guests when the clock changes. The change signal of `time::Manager` serves one waiter, and the real-time clock service already waits on it. A signal for several waiters adds RAM on every board for a rare case.
- Keep the behaviour of record 0033. A guest that waits for a time of day can then be late by the complete step of the clock.

## Consequences

The last paragraph of the consequences of record 0033 does not apply any more. The other decisions of that record stay valid.

## References

- [0033. Wait for window events and signals without polling](0033-wait-for-window-events-and-signals.md)
- [Issue 380](https://github.com/xila-project/applications/issues/380)
