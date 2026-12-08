//! Wasmi-specific cooperative execution. No guest borrow crosses an await.
use super::{
    error::{Error, Result},
    store::GlobalStore,
    translation::GuestMemory,
    wasi::poll_memory::{ClockPoll, PollError},
};
use alloc::string::ToString;
use core::future::Future;
use core::{fmt, num::NonZeroU32, time::Duration};
use wasmi::{Store, TypedFunc, TypedResumableCall, Val};
use xila::task::{Manager, TaskIdentifier, signal::Signal};

#[cfg(all(
    feature = "graphics",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
mod desktop_window_wait {
    use super::{Error, GlobalStore, Result, Store, shutdown_poll_deadline, stop_requested};
    use core::{future::Future, pin::pin, task::Poll};
    use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
    use embassy_time::Instant;
    use portable_atomic_util::{Arc, task::Wake};

    #[derive(Default)]
    pub(super) struct Notification(Signal<CriticalSectionRawMutex, ()>);

    impl Wake for Notification {
        fn wake(this: Arc<Self>) {
            Self::wake_by_ref(&this);
        }

        fn wake_by_ref(this: &Arc<Self>) {
            this.0.signal(());
        }
    }

    pub(super) async fn wait(
        store: &Store<GlobalStore>,
        notification: &Notification,
        deadline: Option<Instant>,
    ) -> Result<()> {
        let mut window = pin!(notification.0.wait());
        loop {
            let mut wake = pin!(xila::task::wait_for_wake(shutdown_poll_deadline(deadline)));
            let notified = core::future::poll_fn(|context| {
                if window.as_mut().poll(context).is_ready() {
                    return Poll::Ready(true);
                }
                wake.as_mut().poll(context).map(|()| false)
            })
            .await;
            if notified || deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                return Ok(());
            }
            if stop_requested(store).await {
                return Err(Error::Interrupted);
            }
        }
    }
}

pub enum PendingCall {
    Yield,
    ClockPoll {
        poll: ClockPoll,
        memory: wasmi::Memory,
    },
    #[cfg(feature = "graphics")]
    Graphics {
        call: super::graphics::GraphicsCall,
        memory: wasmi::Memory,
    },
    #[cfg(feature = "graphics")]
    WindowWaitEvent {
        call: super::graphics::GraphicsCall,
    },
    Path(super::wasi::path::PendingPathCall),
    #[cfg(feature = "task_metrics")]
    TaskMetrics {
        request: super::metrics_call::Request,
        memory: wasmi::Memory,
    },
}

#[derive(Debug)]
pub(crate) struct Suspend;
impl fmt::Display for Suspend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("cooperative VM suspension")
    }
}
impl wasmi::errors::HostError for Suspend {}

pub(crate) fn clock_now(
    context: &xila::executable::ExecutableContext,
    required: [bool; 2],
) -> core::result::Result<[u64; 2], PollError> {
    clock_snapshot(context.time_manager, required)
}

pub(crate) fn clock_value(
    manager: &xila::time::Manager<'_>,
    id: usize,
) -> core::result::Result<u64, PollError> {
    match id {
        0 => {
            let realtime = manager.realtime_now().map_err(|error| match error {
                xila::time::Error::Overflow => PollError::Overflow,
                _ => PollError::Io,
            })?;
            u64::try_from(realtime.as_nanos()).map_err(|_| PollError::Overflow)
        }
        1 => monotonic_now(manager).map_err(|_| PollError::Overflow),
        _ => Err(PollError::NotSupported),
    }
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

pub(crate) fn monotonic_now(
    manager: &xila::time::Manager<'_>,
) -> core::result::Result<u64, wasmi::Error> {
    // Keep the source's epoch: absolute WASI deadlines and clock_time_get must
    // agree, even when a manager is created after the executor has started.
    u64::try_from(manager.monotonic_now().as_nanos())
        .map_err(|_| wasmi::Error::new("clock overflow"))
}

/// How the run loop waits before checking a clock poll again.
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

fn poll_wait(delay: Duration, zero_relative_timeout: bool) -> PollWait {
    if !delay.is_zero() {
        PollWait::Sleep(delay)
    } else if zero_relative_timeout {
        PollWait::Throttled
    } else {
        PollWait::Yield
    }
}

/// Whether this execution must stop: its own control token, a termination or
/// interrupt signal sent to its task, or the legacy native-runner broadcast.
async fn stop_requested(store: &Store<GlobalStore>) -> bool {
    if store.data().control.is_stopped() || super::shutdown_requested() {
        return true;
    }
    let manager = store.data().context.task_manager;
    let task = manager.get_current_task_identifier().await;
    task_stop_requested(manager, task)
}

/// Read the pending stop signal without consuming it or suspending.
fn task_stop_requested(manager: &Manager, task: TaskIdentifier) -> bool {
    matches!(
        manager.peek_signal(task),
        Ok(Some(Signal::Termination | Signal::Interrupt))
    )
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn shutdown_poll_deadline(
    deadline: Option<embassy_time::Instant>,
) -> Option<embassy_time::Instant> {
    let cap = embassy_time::Instant::now()
        + embassy_time::Duration::from_millis(super::SHUTDOWN_POLL_INTERVAL.as_millis() as u64);
    Some(match deadline {
        Some(deadline) => deadline.min(cap),
        None => cap,
    })
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn shutdown_poll_deadline(
    deadline: Option<embassy_time::Instant>,
) -> Option<embassy_time::Instant> {
    deadline
}

// Core locks, ExecutionControl and task signals wake the task directly. Standard
// native hosts also poll the signal-handler shutdown flag at a bounded interval.
async fn wait_for_operation<F: Future>(
    store: &Store<GlobalStore>,
    operation: F,
) -> Result<F::Output> {
    let mut operation = core::pin::pin!(operation);
    loop {
        if stop_requested(store).await {
            return Err(Error::Interrupted);
        }
        let mut shutdown_timer = shutdown_poll_deadline(None).map(embassy_time::Timer::at);
        let mut polled = false;
        let outcome = core::future::poll_fn(|context| {
            store.data().control.register_waker(context.waker());
            if store.data().control.is_stopped() || super::shutdown_requested() {
                return core::task::Poll::Ready(Some(Err(Error::Interrupted)));
            }
            if let core::task::Poll::Ready(output) = operation.as_mut().poll(context) {
                return core::task::Poll::Ready(Some(Ok(output)));
            }
            if let Some(timer) = shutdown_timer.as_mut()
                && Future::poll(core::pin::Pin::new(timer), context).is_ready()
            {
                return core::task::Poll::Ready(None);
            }
            if core::mem::replace(&mut polled, true) {
                return core::task::Poll::Ready(None);
            }
            core::task::Poll::Pending
        })
        .await;
        if let Some(result) = outcome {
            return result;
        }
    }
}

#[cfg(test)]
pub(crate) fn complete_test_path_call(store: &mut Store<GlobalStore>) -> i32 {
    let Some(PendingCall::Path(operation)) = store.data_mut().pending.take() else {
        panic!("expected a pending path call");
    };
    super::wasi::path::complete(store, xila::task::block_on(operation.0))
}

pub async fn run(
    store: &mut Store<GlobalStore>,
    start: TypedFunc<(), ()>,
    instruction_limit: NonZeroU32,
) -> Result<()> {
    match run_with_arguments(store, start, (), instruction_limit).await {
        Err(Error::Runtime(0)) => Ok(()),
        result => result,
    }
}

/// Run a typed guest function and complete its suspended imports.
pub async fn run_with_arguments<Parameters: wasmi::WasmParams, Results: wasmi::WasmResults>(
    store: &mut Store<GlobalStore>,
    start: TypedFunc<Parameters, Results>,
    parameters: Parameters,
    instruction_limit: NonZeroU32,
) -> Result<Results> {
    if stop_requested(store).await {
        return Err(Error::Interrupted);
    }
    store.set_fuel(instruction_limit.get() as u64)?;
    let mut call = match start.call_resumable(&mut *store, parameters) {
        Ok(call) => call,
        Err(error) => {
            store.data_mut().pending = None;
            return Err(error.into());
        }
    };
    loop {
        let pending = store.data_mut().pending.take();
        if stop_requested(store).await {
            return Err(Error::Interrupted);
        }
        call = match call {
            TypedResumableCall::Finished(result) => return Ok(result),
            TypedResumableCall::OutOfFuel(call) => {
                xila::task::yield_now().await;
                if stop_requested(store).await {
                    return Err(Error::Interrupted);
                }
                // A single bulk operation may require more than one normal quantum.
                let fuel = u64::from(instruction_limit.get()).max(call.required_fuel());
                store.set_fuel(fuel)?;
                call.resume(&mut *store)?
            }
            TypedResumableCall::HostTrap(call) => {
                if call.host_error().downcast_ref::<Suspend>().is_some() {
                    let pending =
                        pending.ok_or_else(|| wasmi::Error::new("missing pending call"))?;
                    let context = store.data().context;
                    let errno = match pending {
                        PendingCall::Yield => {
                            xila::task::yield_throttled().await;
                            0
                        }
                        #[cfg(feature = "task_metrics")]
                        PendingCall::TaskMetrics { request, memory } => {
                            // A sample costs more than the fuel of the call:
                            // let other tasks run however often the guest asks.
                            xila::task::yield_now().await;
                            let (bytes, data) = memory.data_and_store_mut(&mut *store);
                            request.complete(
                                &mut data.task_metrics,
                                context.task_manager,
                                &mut GuestMemory::new(bytes),
                            )
                        }
                        PendingCall::ClockPoll { poll, memory } => {
                            let required = poll.required_clocks();
                            loop {
                                if stop_requested(store).await {
                                    return Err(Error::Interrupted);
                                }
                                let now = match clock_now(context, required) {
                                    Ok(now) => now,
                                    Err(error) => break i32::from(error),
                                };
                                match poll_wait(poll.delay(now), poll.has_zero_relative_timeout()) {
                                    PollWait::Sleep(delay) => {
                                        let nanoseconds =
                                            u64::try_from(delay.as_nanos()).unwrap_or(u64::MAX);
                                        let deadline = shutdown_poll_deadline(Some(
                                            xila::task::deadline_after_nanoseconds(nanoseconds),
                                        ));
                                        let waker = core::future::poll_fn(|context| {
                                            core::task::Poll::Ready(context.waker().clone())
                                        })
                                        .await;
                                        store.data().control.register_waker(&waker);
                                        if store.data().control.is_stopped()
                                            || super::shutdown_requested()
                                        {
                                            return Err(Error::Interrupted);
                                        }
                                        xila::task::wait_for_wake(deadline).await;
                                    }
                                    PollWait::Throttled => xila::task::yield_throttled().await,
                                    PollWait::Yield => xila::task::yield_now().await,
                                }
                                let now = match clock_now(context, required) {
                                    Ok(now) => now,
                                    Err(error) => break i32::from(error),
                                };
                                match poll.complete(
                                    &mut GuestMemory::new(memory.data_mut(&mut *store)),
                                    now,
                                ) {
                                    Ok(0) => continue,
                                    Ok(_) => break 0,
                                    Err(error) => break i32::from(error),
                                }
                            }
                        }
                        #[cfg(feature = "graphics")]
                        PendingCall::Graphics { call, memory } => {
                            if let Some(manager) = store.data().graphics.manager() {
                                let task = context.task_manager.get_current_task_identifier().await;
                                let mut guard = wait_for_operation(store, manager.lock()).await?;
                                if store.data().control.is_stopped()
                                    || super::shutdown_requested()
                                    || task_stop_requested(context.task_manager, task)
                                {
                                    return Err(Error::Interrupted);
                                }
                                super::graphics::complete_call(
                                    &mut guard,
                                    &mut *store,
                                    memory,
                                    call,
                                )
                            } else {
                                super::graphics::GraphicsError::Unavailable as i32
                            }
                        }
                        #[cfg(feature = "graphics")]
                        PendingCall::WindowWaitEvent { call } => {
                            if let Some(manager) = store.data().graphics.manager() {
                                let native = super::graphics::native_call(call);
                                #[allow(
                                    clippy::unnecessary_cast,
                                    reason = "Word is u32 on 32-bit targets and u64 on 64-bit hosts"
                                )]
                                let timeout = native.arguments[1] as u32;
                                let deadline = (timeout
                                    != xila::graphics::call::WAIT_WITHOUT_TIME_LIMIT)
                                    .then(|| {
                                        xila::task::deadline_after_nanoseconds(
                                            u64::from(timeout) * 1_000_000,
                                        )
                                    });
                                #[cfg(any(
                                    target_os = "linux",
                                    target_os = "macos",
                                    target_os = "windows"
                                ))]
                                let notification = portable_atomic_util::Arc::new(
                                    desktop_window_wait::Notification::default(),
                                );
                                loop {
                                    if stop_requested(store).await {
                                        return Err(Error::Interrupted);
                                    }
                                    let waker = core::future::poll_fn(|context| {
                                        core::task::Poll::Ready(context.waker().clone())
                                    })
                                    .await;
                                    #[cfg(any(
                                        target_os = "linux",
                                        target_os = "macos",
                                        target_os = "windows"
                                    ))]
                                    let event_waker =
                                        &core::task::Waker::from(notification.clone());
                                    #[cfg(not(any(
                                        target_os = "linux",
                                        target_os = "macos",
                                        target_os = "windows"
                                    )))]
                                    let event_waker = &waker;
                                    let registered = {
                                        let mut guard =
                                            wait_for_operation(store, manager.lock()).await?;
                                        xila::graphics::call::register_event_waker(
                                            &mut guard,
                                            &store.data().graphics,
                                            &native,
                                            event_waker,
                                        )
                                    };
                                    match registered {
                                        Ok(true) => break 0,
                                        Ok(false) => (),
                                        Err(error) => break error as i32,
                                    }
                                    if deadline.is_some_and(|deadline| {
                                        embassy_time::Instant::now() >= deadline
                                    }) {
                                        break super::graphics::GraphicsError::End as i32;
                                    }
                                    // Check task signals without holding the graphics lock. If
                                    // checking yielded, re-check the queue rather than sleeping
                                    // after a missed wakeup.
                                    let mut stop = core::pin::pin!(stop_requested(store));
                                    let mut yielded = false;
                                    let stopped = core::future::poll_fn(|context| {
                                        match stop.as_mut().poll(context) {
                                            core::task::Poll::Ready(stopped) => {
                                                core::task::Poll::Ready(stopped)
                                            }
                                            core::task::Poll::Pending => {
                                                yielded = true;
                                                core::task::Poll::Pending
                                            }
                                        }
                                    })
                                    .await;
                                    if stopped {
                                        return Err(Error::Interrupted);
                                    }
                                    if yielded {
                                        continue;
                                    }
                                    store.data().control.register_waker(&waker);
                                    if store.data().control.is_stopped()
                                        || super::shutdown_requested()
                                    {
                                        return Err(Error::Interrupted);
                                    }
                                    #[cfg(any(
                                        target_os = "linux",
                                        target_os = "macos",
                                        target_os = "windows"
                                    ))]
                                    desktop_window_wait::wait(store, &notification, deadline)
                                        .await?;
                                    #[cfg(not(any(
                                        target_os = "linux",
                                        target_os = "macos",
                                        target_os = "windows"
                                    )))]
                                    xila::task::wait_for_wake(deadline).await;
                                }
                            } else {
                                super::graphics::GraphicsError::Unavailable as i32
                            }
                        }
                        PendingCall::Path(operation) => {
                            let result = wait_for_operation(store, operation.0).await?;
                            if stop_requested(store).await {
                                return Err(Error::Interrupted);
                            }
                            super::wasi::path::complete(store, result)
                        }
                    };
                    call.resume(&mut *store, &[Val::I32(errno)])?
                } else if let Some(code) = store.data().wasi.exit_code {
                    return Err(Error::Runtime(code));
                } else {
                    return Err(Error::Wasm(wasmi::Error::new(
                        call.host_error().to_string(),
                    )));
                }
            }
        };
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_types, reason = "host-only unit tests")]
mod clock_tests {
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
                timestamp: Duration::from_secs(self.0.load(Ordering::Relaxed)).into(),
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
            poll_wait(Duration::from_millis(5), false),
            PollWait::Sleep(Duration::from_millis(5))
        );
        assert_eq!(
            poll_wait(Duration::from_secs(10), true),
            PollWait::Sleep(Duration::from_secs(10))
        );
        // A zero relative timeout is a busy-wait: throttle it.
        assert_eq!(poll_wait(Duration::ZERO, true), PollWait::Throttled);
        // A deadline that has just passed completes after a plain yield.
        assert_eq!(poll_wait(Duration::ZERO, false), PollWait::Yield);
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
        for nanos in [-1, u64::MAX as i128 + 1] {
            manager
                .set_realtime(xila::time::RealtimeSample {
                    timestamp: xila::time::Timestamp::from_nanos(nanos),
                    source: xila::time::ClockSource::Manual,
                    resolution: Duration::from_nanos(1),
                    accuracy: None,
                })
                .unwrap();
            assert_eq!(clock_value(&manager, 0), Err(PollError::Overflow));
        }
        manager
            .set_realtime(xila::time::RealtimeSample {
                timestamp: xila::time::Timestamp::from_nanos(i128::MAX),
                source: xila::time::ClockSource::Manual,
                resolution: Duration::from_nanos(1),
                accuracy: None,
            })
            .unwrap();
        clock.0.store(1, Ordering::Relaxed);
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
