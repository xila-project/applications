use xila::task::{Manager, TaskIdentifier, signal::Signal};

use super::{
    Error, ExecutionControl, GuestMemoryAccess, Limit, Result, wasi_error::Error as WasiError,
};

#[derive(Clone, Copy)]
pub(super) struct Stop<'a> {
    pub control: &'a ExecutionControl,
    pub manager: &'static Manager,
    pub task: TaskIdentifier,
}

impl Stop<'_> {
    pub fn check(self) -> Result<()> {
        if self.control.is_stopped()
            || super::shutdown_requested()
            || matches!(
                self.manager.peek_signal(self.task),
                Ok(Some(Signal::Termination | Signal::Interrupt))
            )
        {
            return Err(Error::Interrupted);
        }
        Ok(())
    }
}

pub(super) fn clock_value(
    time: &xila::time::Manager<'_>,
    id: usize,
) -> core::result::Result<u64, WasiError> {
    let nanoseconds = match id {
        0 => time
            .realtime_now()
            .map_err(|error| match error {
                xila::time::Error::Overflow => WasiError::Overflow,
                _ => WasiError::Io,
            })?
            .as_nanos()
            .try_into(),
        1 => time.monotonic_now().as_nanos().try_into(),
        _ => return Err(WasiError::Notsup),
    };
    nanoseconds.map_err(|_| WasiError::Overflow)
}

pub(super) fn write_clock(
    memory: &mut (impl GuestMemoryAccess + ?Sized),
    offset: u64,
    value: u64,
) -> Option<()> {
    if offset == 0 {
        return None;
    }
    memory.write_bytes(offset, &value.to_le_bytes())
}

/// Limit the reservation to complete pages within the board and engine limits.
pub(super) fn memory_pages(
    memory: wasmparser::MemoryType,
    page_size: u128,
    memory_limit: usize,
    growth_allowance: usize,
    maximum_pages: u128,
) -> core::result::Result<u128, Limit> {
    let initial = u128::from(memory.initial) * page_size;
    if initial > memory_limit as u128 {
        return Err(Limit::MemorySize {
            required: initial,
            maximum: memory_limit,
        });
    }
    let maximum = memory
        .maximum
        .map(u128::from)
        .unwrap_or_else(|| ((initial + growth_allowance as u128) / page_size).min(maximum_pages));
    Ok(maximum.min(memory_limit as u128 / page_size))
}

#[cfg(any(feature = "engine_wasmi", feature = "graphics"))]
pub(super) async fn wait_for_operation<F: core::future::Future>(
    stop: Stop<'_>,
    operation: F,
) -> Result<F::Output> {
    use super::shutdown_poll_deadline;
    use core::{
        future::Future,
        pin::{Pin, pin},
        task::Poll,
    };

    let mut operation = pin!(operation);
    loop {
        stop.check()?;
        let mut timer = shutdown_poll_deadline(None).map(embassy_time::Timer::at);
        let mut polled = false;
        let result = core::future::poll_fn(|context| {
            stop.control.register_waker(context.waker());
            if let Err(error) = stop.check() {
                return Poll::Ready(Some(Err(error)));
            }
            if let Poll::Ready(output) = operation.as_mut().poll(context) {
                return Poll::Ready(Some(Ok(output)));
            }
            if let Some(timer) = timer.as_mut()
                && Future::poll(Pin::new(timer), context).is_ready()
            {
                return Poll::Ready(None);
            }
            if core::mem::replace(&mut polled, true) {
                return Poll::Ready(None);
            }
            Poll::Pending
        })
        .await;
        if let Some(result) = result {
            stop.check()?;
            return result;
        }
    }
}

#[cfg(feature = "graphics")]
pub(super) fn window_deadline(timeout: u32) -> Option<embassy_time::Instant> {
    (timeout != xila::graphics::call::WAIT_WITHOUT_TIME_LIMIT)
        .then(|| xila::task::deadline_after_nanoseconds(u64::from(timeout) * 1_000_000))
}

#[cfg(feature = "graphics")]
pub(super) async fn wait_for_window_event(
    stop: Stop<'_>,
    manager: &'static xila::graphics::Manager,
    graphics: &super::graphics::GraphicsState,
    call: &xila::graphics::call::Call,
    deadline: Option<embassy_time::Instant>,
) -> Result<i32> {
    use core::task::Poll;
    use embassy_time::Instant;
    use xila::graphics::call::{Error as GraphicsError, register_event_waker};

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    let notification =
        portable_atomic_util::Arc::new(super::window_notification::Notification::default());
    loop {
        stop.check()?;
        let waker = core::future::poll_fn(|context| Poll::Ready(context.waker().clone())).await;
        let registered = {
            let mut guard = wait_for_operation(stop, manager.lock()).await?;
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            let event_waker = &core::task::Waker::from(notification.clone());
            #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
            let event_waker = &waker;
            register_event_waker(&mut guard, graphics, call, event_waker)
        };
        match registered {
            Ok(true) => return Ok(0),
            Err(error) => return Ok(error as i32),
            Ok(false) => {}
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return Ok(GraphicsError::End as i32);
        }

        // Register cancellation before the last check. Drop the graphics lock
        // before waiting, and access guest memory only after the wait.
        stop.control.register_waker(&waker);
        stop.check()?;
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        notification
            .wait(deadline, || async { stop.check() })
            .await?;
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        xila::task::wait_for_wake(deadline).await;
    }
}

/// Transfer validated vectors without allocating a host buffer. A short
/// transfer or an error after progress returns the number of bytes moved.
pub(super) fn transfer_vectors<Word: Copy + Into<u64>>(
    bytes: &mut [u8],
    file: &mut xila::virtual_file_system::SynchronousFile<'static>,
    vectors: &[super::translation::WasiVector<Word>],
    write: bool,
) -> core::result::Result<usize, WasiError> {
    use super::{
        vector_snapshot::checked_range, wasi_error::kind_error, wasi_limits::MAXIMUM_IO_BYTES,
    };

    let mut total = 0;
    for vector in vectors {
        let length = vector.length.into().min((MAXIMUM_IO_BYTES - total) as u64);
        if length == 0 {
            continue;
        }
        let range = checked_range(bytes.len(), vector.buffer.into(), length)?;
        let buffer = &mut bytes[range];
        let moved = match if write {
            file.write(buffer)
        } else {
            file.read(buffer)
        } {
            Ok(moved) => moved,
            Err(_) if total > 0 => break,
            Err(error) => return Err(kind_error(error)),
        };
        total += moved;
        if moved < buffer.len() || total >= MAXIMUM_IO_BYTES {
            break;
        }
    }
    Ok(total)
}
