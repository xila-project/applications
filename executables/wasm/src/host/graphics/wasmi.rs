use super::{Function, GraphicsCall, GraphicsError, dispatch};
use crate::host::{
    execution::{PendingCall, Suspend},
    store::GlobalStore,
    translation::{GuestMemory, WasmUsize, get_memory},
};
use wasmi::{Caller, Linker};

#[allow(clippy::too_many_arguments)]
fn call(
    mut caller: Caller<'_, GlobalStore>,
    function: u32,
    a: WasmUsize,
    b: WasmUsize,
    c: WasmUsize,
    d: WasmUsize,
    e: WasmUsize,
    f: WasmUsize,
    g: WasmUsize,
    count: u32,
    result: WasmUsize,
) -> Result<i32, wasmi::Error> {
    let Some(memory) = get_memory(&caller) else {
        return Ok(GraphicsError::InvalidMemory as i32);
    };
    let call = GraphicsCall {
        function,
        arguments: [a, b, c, d, e, f, g],
        count,
        result,
    };
    // Core handles discovery before display lookup and without the graphics lock.
    if function == Function::AbiInformation.id() {
        let (bytes, data) = memory.data_and_store_mut(&mut caller);
        let mut memory = GuestMemory::new(bytes);
        return Ok(dispatch(&mut data.graphics, &mut memory, call)
            .map_or_else(|error| error as i32, |()| 0));
    }
    let context_manager = caller.data().context.graphics_manager;
    let Some(manager) = caller.data().graphics.manager() else {
        return Ok(GraphicsError::Unavailable as i32);
    };
    if !context_manager.is_some_and(|context| core::ptr::eq(context, manager)) {
        return Ok(GraphicsError::Unavailable as i32);
    }
    if let Some(mut guard) = manager.try_lock() {
        return Ok(super::complete_call(&mut guard, &mut caller, memory, call));
    }
    debug_assert!(caller.data().pending.is_none());
    caller.data_mut().pending = Some(PendingCall::Graphics { call, memory });
    Err(wasmi::Error::host(Suspend))
}

pub fn add_to_linker(linker: &mut Linker<GlobalStore>) -> crate::host::error::Result<()> {
    linker.func_wrap("host", "xila_graphics_call", call)?;
    Ok(())
}
