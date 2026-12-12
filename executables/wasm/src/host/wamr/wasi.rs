use wamr_rust_sdk::interpreter::{Arguments, Caller, HostFunction, Parameter};

use super::State;
use crate::host::{
    GuestMemoryAccess,
    operations::{clock_value, transfer_vectors, write_clock},
    translation::WasiVector,
    vector_snapshot::snapshot_vectors,
    wasi_error::Error,
    wasi_limits::MAXIMUM_IOVECS,
};

pub(super) const FUNCTIONS: &[HostFunction<State>] = &[
    HostFunction::new(
        c"clock_time_get",
        &[Parameter::I32, Parameter::I64, Parameter::I32],
        true,
        clock_time_get,
    ),
    HostFunction::new(c"fd_write", &[Parameter::I32; 4], true, fd_write),
    HostFunction::new(c"proc_exit", &[Parameter::I32], false, proc_exit),
];

fn clock_time_get(mut caller: Caller<'_, State>, arguments: Arguments<'_>) -> i32 {
    let time = caller.data().context.time_manager;
    let nanoseconds = match clock_value(time, arguments.i32(0).unwrap() as usize) {
        Ok(value) => value,
        Err(error) => return error.into(),
    };
    let pointer = arguments.i32(2).unwrap() as u32;
    if caller
        .data_and_memory()
        .and_then(|(_, memory)| write_clock(memory, u64::from(pointer), nanoseconds))
        .is_none()
    {
        caller.trap(c"invalid clock output pointer");
    }
    0
}

fn write(mut caller: Caller<'_, State>, arguments: Arguments<'_>) -> Result<(), Error> {
    let (state, memory) = caller.data_and_memory().ok_or(Error::Fault)?;
    let descriptor = match arguments.i32(0).unwrap() {
        1 => &mut state.output,
        2 => &mut state.error,
        _ => return Err(Error::Badf),
    };
    let table = arguments.i32(1).unwrap() as u32;
    let count = arguments.i32(2).unwrap() as u32;
    let written = arguments.i32(3).unwrap() as u32;
    let mut storage = [WasiVector {
        buffer: 0u32,
        length: 0u32,
    }; MAXIMUM_IOVECS];
    let vectors = snapshot_vectors(memory, table, count, written, &mut storage)?;
    let total = transfer_vectors(memory, descriptor, vectors, true)?;
    memory
        .write_bytes(u64::from(written), &(total as u32).to_le_bytes())
        .ok_or(Error::Fault)
}

fn fd_write(caller: Caller<'_, State>, arguments: Arguments<'_>) -> i32 {
    write(caller, arguments).map_or_else(i32::from, |()| 0)
}

fn proc_exit(mut caller: Caller<'_, State>, arguments: Arguments<'_>) -> i32 {
    caller.data_mut().exit = Some(arguments.i32(0).unwrap());
    caller.trap(c"WASI process exit");
    0
}
