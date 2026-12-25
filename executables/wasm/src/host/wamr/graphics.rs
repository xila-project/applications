use core::num::NonZeroU32;
use embassy_time::Instant;

use wamr_rust_sdk::interpreter::{Arguments, Call, Caller, Error, Instance};
use xila::graphics::{
    GraphicsGuard, Manager,
    call::{self, LinearMemory},
};

use super::State as HostState;
use crate::host::{
    error::Result,
    graphics::{self, Function, GraphicsCall, GraphicsError, GraphicsState, native_call},
    operations::{wait_for_operation, wait_for_window_event, window_deadline},
    translation::WasmUsize,
};

pub(super) struct State {
    native: GraphicsState,
    pub pending: Option<Pending>,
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
        }
    }
}

pub(super) fn call(mut caller: Caller<'_, HostState>, arguments: Arguments<'_>) -> i32 {
    let argument = |index| arguments.i32(index).unwrap() as u32;
    let call = GraphicsCall {
        function: argument(0),
        arguments: core::array::from_fn(|index| WasmUsize::from(argument(index + 1))),
        count: argument(8),
        result: WasmUsize::from(argument(9)),
    };

    let Some((state, bytes)) = caller.data_and_memory() else {
        return GraphicsError::InvalidMemory as i32;
    };
    if call.function == Function::AbiInformation.id() {
        return call::execute(
            &mut state.graphics.native,
            &mut LinearMemory::new(bytes, u32::BITS),
            &native_call(call),
        )
        .map_or_else(|error| error as i32, |()| 0);
    }
    let Some(manager) = state.graphics.native.manager() else {
        return GraphicsError::Unavailable as i32;
    };
    let timeout = argument(2);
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
        Pending::WindowEvent(call, window_deadline(timeout))
    } else {
        Pending::Lock(call)
    });
    caller.suspend();
    // A placeholder. The resume replaces it with the status.
    0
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
    graphics::execute_locked(
        guard,
        &mut state.graphics.native,
        &mut LinearMemory::new(bytes, u32::BITS),
        call,
    )
}

/// Completes a suspended call, then resumes the guest with its status.
pub(super) async fn resume(
    instance: &mut Instance<'_, '_, HostState>,
    pending: Pending,
    budget: NonZeroU32,
) -> Result<core::result::Result<Call, Error>> {
    let state = instance.data();
    let manager = state.graphics.native.manager().unwrap();
    let status = match pending {
        Pending::Lock(call) => {
            let mut guard = wait_for_operation(state.stop(), manager.lock()).await?;
            instance
                .data_and_memory()
                .map_or(GraphicsError::InvalidMemory as i32, |(state, bytes)| {
                    execute_locked(&mut guard, state, bytes, call)
                })
        }
        Pending::WindowEvent(call, deadline) => {
            wait_for_window_event(
                state.stop(),
                manager,
                &state.graphics.native,
                &native_call(call),
                deadline,
            )
            .await?
        }
    };
    instance.data().stop().check()?;
    Ok(instance.resume_with_result(status, budget))
}
