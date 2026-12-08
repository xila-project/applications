use wasmi::Caller;

use crate::{
    define_wasi_module,
    host::{
        store::GlobalStore,
        translation::{GuestMemory, GuestPointer, GuestSlice, WasmUsize, get_memory},
        wasi::{
            Error,
            error::{WasiResult, kind_error, wrap_function},
            path::kind_to_filetype,
            rights::right,
        },
    },
};

/// Size of the fixed part of a directory record: next cookie, inode, name length, type, padding.
const RECORD_HEADER_LENGTH: usize = 24;

define_wasi_module! {
    module: "wasi_snapshot_preview1";

    fn fd_readdir(caller: Caller<GlobalStore>, fd: i32, buf_ptr: WasmUsize, buf_len: WasmUsize, cookie: u64, nread_ptr: WasmUsize) -> Result<WasiResult, wasmi::Error> {
        wrap_function!({
            caller.data().wasi.require_rights(fd, right::FD_READDIR)?;
            // Validate the descriptor even for an empty request or the end cookie.
            let mut caller = caller;
            let memory = get_memory(&caller).ok_or(Error::Fault)?;
            let (bytes, state) = memory.data_and_store_mut(&mut caller);
            let directory = state.wasi.get_synchronous_directory(fd as u32).ok_or(Error::Notdir)?;
            let mut guest = GuestMemory::new(bytes);
            let output = GuestPointer::<WasmUsize>::new(nread_ptr);
            guest.validate_pointer(output).ok_or(Error::Fault)?;
            let buffer = guest.bytes_mut(GuestSlice::<u8>::new(buf_ptr, buf_len)).ok_or(Error::Fault)?;

            let mut written = 0;
            if cookie != u64::MAX && !buffer.is_empty() {
                // The memory file system uses a host-sized slot index.
                let cookie = usize::try_from(cookie).map_err(|_| Error::Inval)? as u64;
                // Cookies are opaque backend positions. The live cursor can
                // continue at the last cookie without seeking from the start.
                if directory.get_position().map_err(kind_error)? != cookie {
                    directory.set_position(cookie).map_err(kind_error)?;
                }
                while written < buffer.len() {
                    let Some(entry) = directory.read().map_err(kind_error)? else { break };
                    let next = directory.get_position().map_err(kind_error)?;
                    let name = entry.name.as_bytes();
                    let name_length = u32::try_from(name.len()).map_err(|_| Error::Overflow)?;
                    let record_length = RECORD_HEADER_LENGTH.checked_add(name.len()).ok_or(Error::Overflow)?;
                    // A partial record fills the buffer. Its starting cookie
                    // lets the guest retry the record with a larger buffer.
                    let fitted = record_length.min(buffer.len() - written);
                    let mut header = [0u8; RECORD_HEADER_LENGTH];
                    header[0..8].copy_from_slice(&next.to_le_bytes());
                    header[8..16].copy_from_slice(&entry.inode.to_le_bytes());
                    header[16..20].copy_from_slice(&name_length.to_le_bytes());
                    header[20] = kind_to_filetype(&entry.kind);
                    let record = &mut buffer[written..written + fitted];
                    let header_fitted = fitted.min(RECORD_HEADER_LENGTH);
                    record[..header_fitted].copy_from_slice(&header[..header_fitted]);
                    record[header_fitted..].copy_from_slice(&name[..fitted - header_fitted]);
                    written += fitted;
                }
            }
            guest.write(output, written as WasmUsize).ok_or(Error::Fault)?;
            Ok(())
        })
    }
}
