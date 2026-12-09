use wamr_rust_sdk::interpreter::{Arguments, Caller, HostFunction, Parameter};

use super::State;
use crate::host::{
    translation::{GuestMemory, GuestPointer, GuestSlice, WasiVector},
    vector_snapshot::snapshot_vectors,
    wasi_error::{Error, kind_error},
    wasi_limits::{MAXIMUM_IO_BYTES, MAXIMUM_IOVECS},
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
    let nanoseconds = match arguments.i32(0).unwrap() {
        0 => match time.realtime_now() {
            Ok(now) => u64::try_from(now.as_nanos()),
            Err(xila::time::Error::Overflow) => return Error::Overflow.into(),
            Err(_) => return Error::Io.into(),
        },
        1 => u64::try_from(time.monotonic_now().as_nanos()),
        _ => return Error::Notsup.into(),
    };
    let Ok(nanoseconds) = nanoseconds else {
        return Error::Overflow.into();
    };
    let pointer = GuestPointer::new(arguments.i32(2).unwrap() as u32);
    if caller
        .data_and_memory()
        .and_then(|(_, memory)| GuestMemory::new(memory).write(pointer, nanoseconds))
        .is_none()
    {
        caller.trap(c"invalid clock output pointer");
    }
    0
}

fn write(mut caller: Caller<'_, State>, arguments: Arguments<'_>) -> Result<(), Error> {
    let (state, memory) = caller.data_and_memory().ok_or(Error::Fault)?;
    let mut memory = GuestMemory::new(memory);
    let descriptor = match arguments.i32(0).unwrap() {
        1 => &mut state.output,
        2 => &mut state.error,
        _ => return Err(Error::Badf),
    };
    let table = arguments.i32(1).unwrap() as u32;
    let count = arguments.i32(2).unwrap() as u32;
    let written = arguments.i32(3).unwrap() as u32;
    let mut storage = [WasiVector::new(0, 0); MAXIMUM_IOVECS];
    let vectors = snapshot_vectors(&memory, table, count, written, &mut storage)?;
    let mut total = 0;
    for vector in vectors {
        let length = vector.length.min((MAXIMUM_IO_BYTES - total) as u32);
        if length == 0 {
            continue;
        }
        let bytes = memory
            .bytes(GuestSlice::new(vector.buffer, length))
            .ok_or(Error::Fault)?;
        let transferred = match descriptor.write(bytes) {
            Ok(transferred) => transferred,
            Err(_) if total > 0 => break,
            Err(error) => return Err(kind_error(error)),
        };
        total += transferred;
        if transferred < bytes.len() || total >= MAXIMUM_IO_BYTES {
            break;
        }
    }
    memory
        .write(GuestPointer::new(written), total as u32)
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
