use core::time::Duration;

use crate::{
    define_wasi_module,
    host::{
        error::Result,
        shutdown_poll_deadline,
        translation::WasmUsize,
        wasi::{
            Error, Pending, WasiCaller,
            poll_memory::{ClockPoll, PollError, REALTIME},
        },
    },
};

pub(crate) fn clock_value(
    manager: &xila::time::Manager<'_>,
    id: usize,
) -> core::result::Result<u64, PollError> {
    crate::host::operations::clock_value(manager, id).map_err(|error| match error {
        Error::Overflow => PollError::Overflow,
        Error::Notsup => PollError::NotSupported,
        _ => PollError::Io,
    })
}

fn clock_snapshot(
    manager: &xila::time::Manager<'_>,
    required: [bool; 2],
) -> core::result::Result<[u64; 2], PollError> {
    let mut now = [0; 2];
    for id in 0..2 {
        if required[id] {
            now[id] = clock_value(manager, id)?;
        }
    }
    Ok(now)
}

/// How a pending clock poll waits before it checks the clocks again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PollWait {
    /// A deadline is ahead: sleep until it.
    Sleep(Duration),
    /// A zero relative timeout, the guest busy-wait idiom: a throttled yield,
    /// so the guest cannot starve the other tasks.
    Throttled,
    /// A deadline that has already passed: yield once, then complete it.
    Yield,
}

/// The longest sleep of a poll with an absolute deadline on the real-time
/// clock. The user or the network can set that clock during the sleep, and the
/// sleep uses the monotonic clock. The poll then sees the new time after at
/// most this duration (xila-project/applications#380).
const REALTIME_SLEEP_LIMIT: Duration = Duration::from_secs(1);

fn poll_wait(delay: Duration, zero_relative_timeout: bool, realtime_deadline: bool) -> PollWait {
    if !delay.is_zero() {
        PollWait::Sleep(if realtime_deadline {
            delay.min(REALTIME_SLEEP_LIMIT)
        } else {
            delay
        })
    } else if zero_relative_timeout {
        PollWait::Throttled
    } else {
        PollWait::Yield
    }
}

/// Waits until a subscription of `poll` is due, then writes its events.
pub(super) async fn complete<C: WasiCaller>(caller: &mut C, poll: ClockPoll) -> Result<i32> {
    let time = caller.context().time_manager;
    let required = poll.required_clocks();
    loop {
        caller.stop().check()?;
        let now = match clock_snapshot(time, required) {
            Ok(now) => now,
            Err(error) => return Ok(i32::from(error)),
        };
        match poll_wait(
            poll.delay(now),
            poll.has_zero_relative_timeout(),
            required[REALTIME],
        ) {
            PollWait::Sleep(delay) => {
                let nanoseconds = u64::try_from(delay.as_nanos()).unwrap_or(u64::MAX);
                let deadline = shutdown_poll_deadline(Some(
                    xila::task::deadline_after_nanoseconds(nanoseconds),
                ));
                let waker = core::future::poll_fn(|context| {
                    core::task::Poll::Ready(context.waker().clone())
                })
                .await;
                let stop = caller.stop();
                stop.control.register_waker(&waker);
                stop.check()?;
                xila::task::wait_for_wake(deadline).await;
            }
            PollWait::Throttled => xila::task::yield_throttled().await,
            PollWait::Yield => xila::task::yield_now().await,
        }
        let now = match clock_snapshot(time, required) {
            Ok(now) => now,
            Err(error) => return Ok(i32::from(error)),
        };
        let mut memory = match caller.memory() {
            Ok(memory) => memory,
            Err(error) => return Ok(error.into()),
        };
        match poll.complete(&mut memory, now) {
            Ok(0) => continue,
            Ok(_) => return Ok(0),
            Err(error) => return Ok(i32::from(error)),
        }
    }
}

define_wasi_module! {
    module: "wasi_snapshot_preview1";

    fn poll_oneoff(caller, subscriptions: WasmUsize, events: WasmUsize, count: WasmUsize, written: WasmUsize) -> i32 {
        let manager = caller.context().time_manager;
        let memory = match caller.memory() {
            Ok(memory) => memory,
            Err(error) => return Ok(error.into()),
        };
        match ClockPoll::prepare(&memory, subscriptions, events, count, written, |id| clock_value(manager, id)) {
            Ok(poll) => Err(caller.suspend(Pending::ClockPoll(poll))),
            Err(error) => Ok(i32::from(error)),
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_types, reason = "host-only unit tests")]
mod tests {
    use super::*;
    use crate::host::translation::GuestMemory;
    use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    struct WallClock(AtomicU64, AtomicBool);
    impl WallClock {
        fn new(seconds: u64) -> Self {
            Self(AtomicU64::new(seconds), AtomicBool::new(false))
        }
    }
    impl xila::time::RealtimeSource for WallClock {
        fn read(&self) -> xila::time::Result<xila::time::RealtimeSample> {
            if self.1.load(Ordering::Relaxed) {
                return Err(xila::time::Error::DeviceError(
                    xila::io_error::Kind::InputOutput,
                ));
            }
            Ok(xila::time::RealtimeSample {
                timestamp: Duration::from_secs(self.0.load(Ordering::Relaxed)).try_into()?,
                source: xila::time::ClockSource::Host,
                resolution: Duration::from_millis(1),
                accuracy: None,
            })
        }
    }

    struct Monotonic(core::sync::atomic::AtomicU64);
    impl xila::time::MonotonicClock for Monotonic {
        fn now(&self) -> Duration {
            Duration::from_millis(self.0.load(Ordering::Relaxed))
        }
    }

    #[test]
    fn poll_wait_sleeps_for_deadlines_and_throttles_busy_waits() {
        // A deadline ahead sleeps for the full remaining delay.
        assert_eq!(
            poll_wait(Duration::from_millis(5), false, false),
            PollWait::Sleep(Duration::from_millis(5))
        );
        assert_eq!(
            poll_wait(Duration::from_secs(10), true, false),
            PollWait::Sleep(Duration::from_secs(10))
        );
        // A deadline on the real-time clock is checked again after the limit.
        assert_eq!(
            poll_wait(Duration::from_secs(10), false, true),
            PollWait::Sleep(REALTIME_SLEEP_LIMIT)
        );
        assert_eq!(
            poll_wait(Duration::from_millis(5), false, true),
            PollWait::Sleep(Duration::from_millis(5))
        );
        // A zero relative timeout is a busy-wait: throttle it.
        assert_eq!(poll_wait(Duration::ZERO, true, false), PollWait::Throttled);
        // A deadline that has just passed completes after a plain yield.
        assert_eq!(poll_wait(Duration::ZERO, false, false), PollWait::Yield);
    }

    #[test]
    fn monotonic_clock_is_independent_of_wall_clock_corrections() {
        let device = WallClock::new(1000);
        let clock = Monotonic(AtomicU64::new(500));
        let manager = xila::time::Manager::with_monotonic_clock(&device, &clock).unwrap();
        let first = clock_snapshot(&manager, [true, true]).unwrap();
        device.0.store(2000, Ordering::Relaxed);
        clock.0.store(501, Ordering::Relaxed);
        assert_eq!(clock_value(&manager, 0), Ok(1_000_001_000_000));
        manager.synchronize(&device).unwrap();
        let forward = clock_snapshot(&manager, [true, true]).unwrap();
        device.0.store(1500, Ordering::Relaxed);
        clock.0.store(502, Ordering::Relaxed);
        manager.synchronize(&device).unwrap();
        let backward = clock_snapshot(&manager, [true, true]).unwrap();
        assert_eq!(first[0], 1_000_000_000_000);
        assert_eq!(backward[0], 1_500_000_000_000);
        assert_eq!(first[1], 500_000_000);
        assert_eq!(forward[1], 501_000_000);
        assert_eq!(backward[1], 502_000_000);
    }

    #[test]
    fn wasi_realtime_overflow_and_unsigned_range_are_errors() {
        let clock = Monotonic(AtomicU64::new(0));
        let manager = xila::time::Manager::with_clock(&clock);
        assert_eq!(clock_value(&manager, 0), Err(PollError::Io));
        assert_eq!(clock_value(&manager, 1), Ok(0));
        let maximum_seconds = (u64::MAX / 1_000_000_000) as i64;
        let maximum_fraction = (u64::MAX % 1_000_000_000) as u32;
        for (timestamp, expected) in [
            (
                xila::time::Timestamp::new(-1, 999_999_999).unwrap(),
                Err(PollError::Overflow),
            ),
            (
                xila::time::Timestamp::new(maximum_seconds, maximum_fraction).unwrap(),
                Ok(u64::MAX),
            ),
            (
                xila::time::Timestamp::new(maximum_seconds, maximum_fraction + 1).unwrap(),
                Err(PollError::Overflow),
            ),
        ] {
            manager
                .set_realtime(xila::time::RealtimeSample {
                    timestamp,
                    source: xila::time::ClockSource::Manual,
                    resolution: Duration::from_nanos(1),
                    accuracy: None,
                })
                .unwrap();
            assert_eq!(clock_value(&manager, 0), expected);
        }
        manager
            .set_realtime(xila::time::RealtimeSample {
                timestamp: xila::time::Timestamp::new(i64::MAX, 999_999_999).unwrap(),
                source: xila::time::ClockSource::Manual,
                resolution: Duration::from_nanos(1),
                accuracy: None,
            })
            .unwrap();
        clock.0.store(1, Ordering::Relaxed);
        assert_eq!(manager.realtime_now(), Err(xila::time::Error::Overflow));
        assert_eq!(clock_value(&manager, 0), Err(PollError::Overflow));
    }

    #[test]
    fn wasi_monotonic_nanoseconds_report_overflow() {
        let device = WallClock::new(1_000);
        let clock = Monotonic(AtomicU64::new(18_446_744_073_710));
        let manager = xila::time::Manager::with_monotonic_clock(&device, &clock).unwrap();
        assert!(clock_snapshot(&manager, [true, true]).is_err());
    }

    #[test]
    fn monotonic_poll_ignores_utc_failure_before_and_after_suspension() {
        use crate::host::{translation::GuestPointer, wasi::poll_memory::Subscription};
        let device = WallClock::new(1_000);
        let clock = Monotonic(AtomicU64::new(500));
        let manager = xila::time::Manager::with_monotonic_clock(&device, &clock).unwrap();
        let mut bytes = [0u8; 256];
        let mut memory = GuestMemory::new(&mut bytes);
        memory
            .write(
                GuestPointer::new(8),
                Subscription {
                    userdata: 42,
                    tag: 0,
                    clock: 1,
                    timeout: 10_000_000,
                    precision: 0,
                    flags: 0,
                },
            )
            .unwrap();
        manager.invalidate();
        let poll =
            ClockPoll::prepare(&memory, 8, 64, 1, 200, |id| clock_value(&manager, id)).unwrap();
        let now = clock_snapshot(&manager, poll.required_clocks()).unwrap();
        assert_eq!(poll.delay(now), Duration::from_millis(10));
        assert_eq!(poll.complete(&mut memory, now).unwrap(), 0);
        clock.0.store(510, Ordering::Relaxed);
        let now = clock_snapshot(&manager, poll.required_clocks()).unwrap();
        assert_eq!(poll.delay(now), Duration::ZERO);
        assert_eq!(poll.complete(&mut memory, now).unwrap(), 1);
        let event: crate::host::wasi::poll_memory::PollEvent =
            memory.read(GuestPointer::new(64)).unwrap();
        assert_eq!(event.userdata, 42);
    }
}
