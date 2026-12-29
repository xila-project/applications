//! `random_get`: fills the guest buffer from `/devices/random/source`.
//!
//! The device opens asynchronously, and a large request must let the other
//! tasks run. The call thus gives its buffer to the engine as
//! [`Pending::Random`], and [`complete`] does all the work.

use xila::{
    file_system::{AccessFlags, Path},
    virtual_file_system::SynchronousFile,
};

use crate::{
    define_wasi_module,
    host::{
        error::Result,
        translation::{GuestSlice, WasmUsize},
        wasi::{Error, Pending, WasiCaller, error::wrap_function, limits::RANDOM_CHUNK_BYTES},
    },
};

/// Fills `buffer` and returns the errno of the call. The other tasks run after
/// each [`RANDOM_CHUNK_BYTES`]. Returns an error if the guest is stopped.
pub(super) async fn complete(caller: &mut impl WasiCaller, buffer: GuestSlice<u8>) -> Result<i32> {
    let path = Path::from_str("/devices/random/source");
    let task = caller.wasi().task;
    let file_system = caller.context().virtual_file_system;
    // A stop does not end the open, which waits only for the file system. A
    // wait that a stop ends costs about 700 bytes of flash memory here.
    let open = file_system.open(&path, AccessFlags::Read.into(), task);
    let Ok(file) = open.await else {
        return Ok(Error::Io.into());
    };
    let mut file = file.into_synchronous_file();
    for offset in (0..buffer.len()).step_by(RANDOM_CHUNK_BYTES) {
        if offset != 0 {
            xila::task::yield_now().await;
        }
        caller.stop().check()?;
        let length = (buffer.len() - offset).min(RANDOM_CHUNK_BYTES as WasmUsize);
        let part = GuestSlice::new(buffer.offset() + offset, length);
        if let Err(error) = fill(caller, &mut file, part) {
            return Ok(error.into());
        }
    }
    Ok(0)
}

/// Fills `part`. A device can give fewer bytes than a read asks for.
fn fill(
    caller: &mut impl WasiCaller,
    file: &mut SynchronousFile<'_>,
    part: GuestSlice<u8>,
) -> core::result::Result<(), Error> {
    let mut memory = caller.memory()?;
    let mut rest = memory.bytes_mut(part).ok_or(Error::Fault)?;
    while !rest.is_empty() {
        match file.read(rest) {
            Ok(count @ 1..) => rest = &mut rest[count..],
            _ => return Err(Error::Io),
        }
    }
    Ok(())
}

define_wasi_module! {
    module: "wasi_snapshot_preview1";

    fn random_get(caller, buf_ptr: WasmUsize, buf_len: WasmUsize) -> i32 {
        wrap_function!({
            let buffer = GuestSlice::new(buf_ptr, buf_len);
            caller.memory()?.validate_slice(buffer).ok_or(Error::Fault)?;
            Err(caller.suspend(Pending::Random(buffer)).into())
        })
    }
}
