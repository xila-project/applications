//! `random_get`: fills the guest buffer from `/devices/random/source`.
//!
//! The device opens asynchronously. The call gives the open to the engine as
//! a path operation ([`Pending::Path`]), so the engines wait for it as for the
//! other path calls. The completion fills the buffer.

use alloc::boxed::Box;
use xila::{
    file_system::{AccessFlags, Path},
    task::TaskIdentifier,
    virtual_file_system::{SynchronousFile, VirtualFileSystem},
};

use crate::{
    define_wasi_module,
    host::{
        translation::{GuestMemory, GuestSlice, WasmUsize},
        wasi::{
            Error, Pending, WasiContext,
            error::wrap_function,
            limits::RANDOM_CHUNK_BYTES,
            path::{Completion, Finish, PendingPathCall},
        },
    },
};

/// Opens the random device for the buffer at `pointer`. The buffer keeps
/// guest offsets: the memory can move during the wait.
async fn open(
    file_system: &'static VirtualFileSystem,
    task: TaskIdentifier,
    pointer: WasmUsize,
    length: WasmUsize,
) -> Result<Completion, Error> {
    let path = Path::from_str("/devices/random/source");
    let file = file_system
        .open(&path, AccessFlags::Read.into(), task)
        .await
        .map_err(|_| Error::Io)?;
    let mut file = file.into_synchronous_file();
    // Fill the guest buffer from the open device, then close it.
    let finish: Finish = Box::new(move |_: &mut WasiContext, bytes: &mut [u8]| {
        let filled = fill(&mut GuestMemory::new(bytes), &mut file, pointer, length);
        let closed = file.close(file_system).map_err(|_| Error::Io);
        filled.and(closed)
    });
    Ok(Completion::Finish(finish))
}

/// Reads the device in chunks of [`RANDOM_CHUNK_BYTES`] into the guest buffer.
fn fill(
    memory: &mut GuestMemory<'_>,
    file: &mut SynchronousFile<'static>,
    pointer: WasmUsize,
    length: WasmUsize,
) -> Result<(), Error> {
    let length = usize::try_from(length).map_err(|_| Error::Fault)?;
    let mut chunk = [0u8; RANDOM_CHUNK_BYTES];
    let mut offset = 0usize;
    while offset < length {
        let chunk_length = core::cmp::min(RANDOM_CHUNK_BYTES, length - offset);
        let read = file
            .read(&mut chunk[..chunk_length])
            .map_err(|_| Error::Io)?;
        if read != chunk_length {
            return Err(Error::Io);
        }
        let guest_offset = pointer
            .checked_add(WasmUsize::try_from(offset).map_err(|_| Error::Overflow)?)
            .ok_or(Error::Overflow)?;
        memory
            .bytes_mut(GuestSlice::new(
                guest_offset,
                WasmUsize::try_from(chunk_length).map_err(|_| Error::Overflow)?,
            ))
            .ok_or(Error::Fault)?
            .copy_from_slice(&chunk[..chunk_length]);
        offset += chunk_length;
    }
    Ok(())
}

define_wasi_module! {
    module: "wasi_snapshot_preview1";

    fn random_get(caller, buf_ptr: WasmUsize, buf_len: WasmUsize) -> i32 {
        wrap_function!({
            caller.memory()?
                .validate_slice(GuestSlice::<u8>::new(buf_ptr, buf_len)).ok_or(Error::Fault)?;
            let file_system = caller.context().virtual_file_system;
            let task = caller.wasi().task;
            let operation = Box::pin(open(file_system, task, buf_ptr, buf_len));
            Err(caller.suspend(Pending::Path(PendingPathCall(operation))).into())
        })
    }
}
