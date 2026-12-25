//! The Wasm transport of Core's graphics executor.
//!
//! Core owns the graphics service: the call table, the lock, each process's
//! object handles and the event queue. A guest reaches it through the
//! `xila_graphics_call_retry` import, and the only thing this module adds is the
//! translation of guest addresses: the guest's linear memory is the transport,
//! with offsets as pointers and words as wide as the guest's address space.
#[cfg(feature = "engine_wasmi")]
pub mod wasmi;

use crate::host::translation::{GuestMemory, WasmUsize};
use xila::graphics::call::{self, Call, LinearMemory, Word};
pub use xila::graphics::call::{Error as GraphicsError, Function, State as GraphicsState};

/// One call as the guest passed it, in guest words.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct GraphicsCall {
    pub function: u32,
    pub arguments: [WasmUsize; 7],
    pub count: u32,
    pub result: WasmUsize,
}

// A guest word must fit the host's: 64-bit guest memory only runs on 64-bit hosts.
const _: () = assert!(WasmUsize::BITS <= Word::BITS);

/// Run one guest call on the guest's graphics state.
pub fn dispatch(
    state: &mut GraphicsState,
    memory: &mut GuestMemory<'_>,
    call: GraphicsCall,
) -> Result<(), GraphicsError> {
    call::execute(
        state,
        &mut LinearMemory::new(memory.as_mut_slice(), WasmUsize::BITS),
        &native_call(call),
    )
}

/// Borrow guest memory only while the graphics lock is held.
#[cfg(feature = "engine_wasmi")]
pub(super) fn complete_call(
    guard: &mut xila::graphics::GraphicsGuard<'_>,
    mut store: impl ::wasmi::AsContextMut<Data = super::store::GlobalStore>,
    memory: ::wasmi::Memory,
    call: GraphicsCall,
) -> i32 {
    let (bytes, data) = memory.data_and_store_mut(store.as_context_mut());
    data.graphics
        .set_file_system(data.context.virtual_file_system, data.wasi.task);
    execute_locked(
        guard,
        &mut data.graphics,
        &mut LinearMemory::new(bytes, WasmUsize::BITS),
        call,
    )
}

/// Check the call and run it under the graphics lock that the caller holds.
pub(super) fn execute_locked(
    guard: &mut xila::graphics::GraphicsGuard<'_>,
    state: &mut GraphicsState,
    memory: &mut LinearMemory<'_>,
    call: GraphicsCall,
) -> i32 {
    let call = native_call(call);
    call::prepare(memory, &call)
        .and_then(|prepared| match prepared {
            Some(prepared) => call::execute_locked(guard, state, memory, prepared),
            None => Ok(()),
        })
        .map_or_else(|error| error as i32, |()| 0)
}

pub(super) fn native_call(call: GraphicsCall) -> Call {
    Call {
        function: call.function,
        arguments: call.arguments.map(|word| word as Word),
        count: call.count,
        result: call.result as Word,
    }
}
