use core::{future::Future, task::Poll};

use embassy_time::Instant;
use wamr_rust_sdk::interpreter::{Arguments, Caller, Instance};
use xila::{
    graphics::{
        GraphicsGuard, Manager,
        call::{self, LinearMemory},
    },
    task,
};

use super::State as HostState;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use crate::host::window_notification::Notification;
use crate::host::{
    error::Result,
    graphics::{Function, GraphicsCall, GraphicsError, GraphicsState, dispatch, native_call},
    shutdown_poll_deadline,
    translation::GuestMemory,
};

pub(super) struct State {
    native: GraphicsState,
    pub pending: Option<Pending>,
    completed: Option<(GraphicsCall, i32)>,
}

pub(super) enum Pending {
    Lock(GraphicsCall),
    WindowEvent(GraphicsCall, Option<Instant>),
}

impl State {
    pub fn new(manager: Option<&'static Manager>) -> Self {
        Self {
            native: GraphicsState::new(manager),
            pending: None,
            completed: None,
        }
    }
}

pub(super) fn call(mut caller: Caller<'_, HostState>, arguments: Arguments<'_>) -> i32 {
    let argument = |index| arguments.i32(index).unwrap() as u32;
    let call = GraphicsCall {
        function: argument(0),
        arguments: core::array::from_fn(|index| argument(index + 1)),
        count: argument(8),
        result: argument(9),
    };

    let Some((state, bytes)) = caller.data_and_memory() else {
        return GraphicsError::InvalidMemory as i32;
    };
    if let Some((completed, result)) = state.graphics.completed.take() {
        return if completed == call {
            result
        } else {
            GraphicsError::InvalidValue as i32
        };
    }
    if call.function == Function::AbiInformation.id() {
        return dispatch(
            &mut state.graphics.native,
            &mut GuestMemory::new(bytes),
            call,
        )
        .map_or_else(|error| error as i32, |()| 0);
    }
    let Some(manager) = state.graphics.native.manager() else {
        return GraphicsError::Unavailable as i32;
    };
    let timeout = call.arguments[1];
    let waits_for_event = call.function == Function::WindowWaitEvent.id() && timeout != 0;
    if waits_for_event {
        let mut memory = LinearMemory::new(bytes, u32::BITS);
        if let Err(error) = call::prepare(&mut memory, &native_call(call)) {
            return error as i32;
        }
    }
    if let Some(mut guard) = manager.try_lock() {
        let result = execute_locked(&mut guard, state, bytes, call);
        if !waits_for_event || result != GraphicsError::End as i32 {
            return result;
        }
    }

    state.graphics.pending = Some(if waits_for_event {
        let deadline = (timeout != call::WAIT_WITHOUT_TIME_LIMIT)
            .then(|| task::deadline_after_nanoseconds(u64::from(timeout) * 1_000_000));
        Pending::WindowEvent(call, deadline)
    } else {
        Pending::Lock(call)
    });
    caller.suspend();
    crate::GRAPHICS_RETRY
}

fn execute_locked(
    guard: &mut GraphicsGuard<'_>,
    state: &mut HostState,
    bytes: &mut [u8],
    call: GraphicsCall,
) -> i32 {
    state
        .graphics
        .native
        .set_file_system(state.context.virtual_file_system, state.task);
    call::execute_locked(
        guard,
        &mut state.graphics.native,
        &mut LinearMemory::new(bytes, u32::BITS),
        &native_call(call),
    )
    .map_or_else(|error| error as i32, |()| 0)
}

pub(super) async fn complete_pending(
    instance: &mut Instance<'_, '_, HostState>,
    pending: Pending,
) -> Result<()> {
    let state = instance.data();
    let manager = state.graphics.native.manager().unwrap();
    let (call, result) = match pending {
        Pending::Lock(call) => {
            let mut guard = wait_for_lock(state, manager).await?;
            let result = instance
                .data_and_memory()
                .map_or(GraphicsError::InvalidMemory as i32, |(state, bytes)| {
                    execute_locked(&mut guard, state, bytes, call)
                });
            (call, result)
        }
        Pending::WindowEvent(call, deadline) => {
            (call, wait_for_event(state, manager, call, deadline).await?)
        }
    };
    instance.data_mut().graphics.completed = Some((call, result));
    Ok(())
}

async fn wait_for_lock(
    state: &HostState,
    manager: &'static Manager,
) -> Result<GraphicsGuard<'static>> {
    let mut lock = core::pin::pin!(manager.lock());
    loop {
        state.check_stop()?;
        let mut timer = shutdown_poll_deadline(None).map(embassy_time::Timer::at);
        let mut polled = false;
        let result = core::future::poll_fn(|context| {
            state.control.register_waker(context.waker());
            if let Err(error) = state.check_stop() {
                return Poll::Ready(Some(Err(error)));
            }
            if let Poll::Ready(guard) = lock.as_mut().poll(context) {
                return Poll::Ready(Some(Ok(guard)));
            }
            if let Some(timer) = timer.as_mut()
                && Future::poll(core::pin::Pin::new(timer), context).is_ready()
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
            return result;
        }
    }
}

async fn wait_for_event(
    state: &HostState,
    manager: &'static Manager,
    call: GraphicsCall,
    deadline: Option<Instant>,
) -> Result<i32> {
    let native = native_call(call);
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    let notification = portable_atomic_util::Arc::new(Notification::default());
    loop {
        state.check_stop()?;
        let waker = core::future::poll_fn(|context| Poll::Ready(context.waker().clone())).await;
        let registered = {
            let mut guard = wait_for_lock(state, manager).await?;
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            let event_waker = &core::task::Waker::from(notification.clone());
            #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
            let event_waker = &waker;
            call::register_event_waker(&mut guard, &state.graphics.native, &native, event_waker)
        };
        match registered {
            Ok(true) => return Ok(0),
            Err(error) => return Ok(error as i32),
            Ok(false) => {}
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return Ok(GraphicsError::End as i32);
        }

        // Register cancellation before the last stop check. Hold no graphics lock
        // or guest memory view while parked.
        state.control.register_waker(&waker);
        state.check_stop()?;
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        notification
            .wait(deadline, || async { state.check_stop() })
            .await?;
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        task::wait_for_wake(deadline).await;
    }
}
