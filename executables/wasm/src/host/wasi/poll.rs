use core::{pin::pin, time::Duration};

use xila::file_system::{ReadyEvents, readiness::ReadinessWaiter};

use crate::{
    define_wasi_module,
    host::{
        error::Result,
        shutdown_poll_deadline,
        translation::{GuestMemory, WasmUsize},
        wasi::{
            Error, Pending, WasiCaller, WasiContext,
            error::kind_error,
            poll_memory::{self, PollError, PollEvent, PollRequest},
            rights::right,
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

/// How a pending poll waits before it checks its subscriptions again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PollWait {
    /// Sleep until a descriptor changes, or until the time to the next deadline
    /// passed. `None` if the poll has no clock.
    Sleep(Option<Duration>),
    /// A zero relative timeout, the guest busy-wait idiom: a throttled yield,
    /// so the guest cannot starve the other tasks.
    Throttled,
    /// A deadline that has already passed: yield once, then complete it.
    Yield,
}

fn poll_wait(delay: Option<Duration>, zero_relative_timeout: bool) -> PollWait {
    if delay.is_none_or(|delay| !delay.is_zero()) {
        PollWait::Sleep(delay)
    } else if zero_relative_timeout {
        PollWait::Throttled
    } else {
        PollWait::Yield
    }
}

/// Tells whether `descriptor` is ready for the direction of `event`, and
/// completes the event. An error is an event too, so it ends the wait.
///
/// Sets `assumed` if the device has no readiness probe. The virtual file
/// system then assumes that the device is ready, as `poll` in POSIX.
fn probe(
    wasi: &mut WasiContext,
    descriptor: u32,
    event: &mut PollEvent,
    assumed: &mut bool,
) -> bool {
    direction_ready(wasi, descriptor, event, assumed).unwrap_or_else(|error| {
        event.error = i32::from(error) as u16;
        true
    })
}

fn direction_ready(
    wasi: &mut WasiContext,
    descriptor: u32,
    event: &mut PollEvent,
    assumed: &mut bool,
) -> core::result::Result<bool, Error> {
    let write = event.tag == poll_memory::WRITE;
    let (needed, interest) = if write {
        (right::FD_WRITE, ReadyEvents::WRITE)
    } else {
        (right::FD_READ, ReadyEvents::READ)
    };
    wasi.require_rights(descriptor as i32, needed | right::POLL_FD_READWRITE)?;
    let file = wasi.file_for_transfer(descriptor as i32, write)?;
    let readiness = file.readiness();
    let (events, precise) = readiness.events(interest).map_err(kind_error)?;
    *assumed |= !precise;
    if !write && let Ok(waiting) = file.pipe_bytes_available() {
        event.bytes = waiting as u32;
    }
    if events.contains(ReadyEvents::HANGUP) {
        event.flags = poll_memory::HANGUP;
    }
    if events.intersects(interest | ReadyEvents::HANGUP) {
        Ok(true)
    } else if events.contains(ReadyEvents::ERROR) {
        // A pipe has this state when no reader is left.
        Err(if readiness.is_pipe() {
            Error::Pipe
        } else {
            Error::Io
        })
    } else {
        Ok(false)
    }
}

/// Waits until a subscription of `request` is ready, then writes its events.
///
/// A device that changes wakes the task through the readiness hub of the
/// virtual file system, so a wait for a descriptor needs no timer.
pub(super) async fn complete<C: WasiCaller>(caller: &mut C, request: PollRequest) -> Result<i32> {
    let time = caller.context().time_manager;
    let required = request.required_clocks();
    let has_descriptors = request.has_descriptors();
    let waiter = pin!(ReadinessWaiter::default());
    let mut waited = false;
    loop {
        let waker =
            core::future::poll_fn(|context| core::task::Poll::Ready(context.waker().clone())).await;
        // Register with each source before the checks. A change after a check
        // then ends the wait.
        if has_descriptors && let Err(error) = waiter.as_ref().register(&waker) {
            return Ok(kind_error(error).into());
        }
        let stop = caller.stop();
        stop.control.register_waker(&waker);
        stop.check()?;
        let now = match clock_snapshot(time, required) {
            Ok(now) => now,
            Err(error) => return Ok(i32::from(error)),
        };
        let mut ready = false;
        let mut assumed = false;
        // A request with only clocks, or with a zero timeout, always waits one
        // time: a guest that repeats it must let the other tasks run.
        if waited || (has_descriptors && !request.has_zero_relative_timeout()) {
            let (wasi, bytes) = match caller.split() {
                Ok(parts) => parts,
                Err(error) => return Ok(error.into()),
            };
            let count = request.complete(&mut GuestMemory::new(bytes), now, |descriptor, event| {
                probe(wasi, descriptor, event, &mut assumed)
            });
            match count {
                Ok(count) => ready = count != 0,
                Err(error) => return Ok(i32::from(error)),
            }
        }
        if ready && waited {
            return Ok(0);
        }
        // A guest that repeats a request with a ready descriptor must let the
        // other tasks run too. If the readiness is an assumption, the guest can
        // repeat the request without progress.
        let delay = if ready {
            Some(Duration::ZERO)
        } else {
            request.delay(now)
        };
        match poll_wait(delay, assumed || request.has_zero_relative_timeout()) {
            PollWait::Sleep(delay) => {
                let deadline = delay.map(|delay| {
                    let nanoseconds = u64::try_from(delay.as_nanos()).unwrap_or(u64::MAX);
                    xila::task::deadline_after_nanoseconds(nanoseconds)
                });
                xila::task::wait_for_wake(shutdown_poll_deadline(deadline)).await;
            }
            PollWait::Throttled => xila::task::yield_throttled().await,
            PollWait::Yield => xila::task::yield_now().await,
        }
        if ready {
            return Ok(0);
        }
        waited = true;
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
        match PollRequest::prepare(&memory, subscriptions, events, count, written, |id| clock_value(manager, id)) {
            Ok(poll) => Err(caller.suspend(Pending::Poll(poll))),
            Err(error) => Ok(i32::from(error)),
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_types, reason = "host-only unit tests")]
mod tests {
    use super::*;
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
            poll_wait(Some(Duration::from_millis(5)), false),
            PollWait::Sleep(Some(Duration::from_millis(5)))
        );
        assert_eq!(
            poll_wait(Some(Duration::from_secs(10)), true),
            PollWait::Sleep(Some(Duration::from_secs(10)))
        );
        // A zero relative timeout is a busy-wait: throttle it.
        assert_eq!(poll_wait(Some(Duration::ZERO), true), PollWait::Throttled);
        // A deadline that has just passed completes after a plain yield.
        assert_eq!(poll_wait(Some(Duration::ZERO), false), PollWait::Yield);
        // Without a clock, only a descriptor or a stop ends the sleep.
        assert_eq!(poll_wait(None, false), PollWait::Sleep(None));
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
                    target: 1,
                    timeout: 10_000_000,
                    precision: 0,
                    flags: 0,
                },
            )
            .unwrap();
        manager.invalidate();
        let poll =
            PollRequest::prepare(&memory, 8, 64, 1, 200, |id| clock_value(&manager, id)).unwrap();
        let now = clock_snapshot(&manager, poll.required_clocks()).unwrap();
        assert_eq!(poll.delay(now), Some(Duration::from_millis(10)));
        assert_eq!(poll.complete(&mut memory, now, |_, _| false).unwrap(), 0);
        clock.0.store(510, Ordering::Relaxed);
        let now = clock_snapshot(&manager, poll.required_clocks()).unwrap();
        assert_eq!(poll.delay(now), Some(Duration::ZERO));
        assert_eq!(poll.complete(&mut memory, now, |_, _| false).unwrap(), 1);
        let event: PollEvent = memory.read(GuestPointer::new(64)).unwrap();
        assert_eq!(event.userdata, 42);
    }
}
