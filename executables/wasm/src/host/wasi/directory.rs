use alloc::boxed::Box;

use crate::{
    define_wasi_module,
    host::{
        translation::{GuestMemory, GuestPointer, GuestSlice, WasmUsize},
        wasi::{
            Error,
            context::{FileSystemItem, PartialEntry},
            error::{kind_error, wrap_function},
            path::kind_to_filetype,
            rights::right,
        },
    },
};

/// Size of the fixed part of a directory record: next cookie, inode, name length, type, padding.
const RECORD_HEADER_LENGTH: usize = 24;

define_wasi_module! {
    module: "wasi_snapshot_preview1";

    fn fd_readdir(caller, fd: i32, buf_ptr: WasmUsize, buf_len: WasmUsize, cookie: u64, nread_ptr: WasmUsize) -> i32 {
        wrap_function!({
            caller.wasi().require_rights(fd, right::FD_READDIR)?;
            // Validate the descriptor even for an empty request or the end cookie.
            let (wasi, bytes) = caller.split()?;
            let Some(FileSystemItem::Directory(variant)) = wasi.get_file_system_item(fd as u32) else {
                return Err(Error::Notdir.into());
            };
            let directory = &mut variant.directory;
            let mut guest = GuestMemory::new(bytes);
            let output = GuestPointer::<WasmUsize>::new(nread_ptr);
            guest.validate_pointer(output).ok_or(Error::Fault)?;
            let buffer = guest.bytes_mut(GuestSlice::<u8>::new(buf_ptr, buf_len)).ok_or(Error::Fault)?;

            let mut written = 0;
            if cookie != u64::MAX && !buffer.is_empty() {
                // The memory file system uses a host-sized slot index.
                let cookie = usize::try_from(cookie).map_err(|_| Error::Inval)? as u64;
                // Cookies are opaque backend positions. After an entry is added
                // or removed, the live cursor stays at the correct entry, but
                // its position and a seek to a position can be wrong. The host
                // thus continues the live cursor for the last cookie that it
                // gave, and seeks only for another cookie.
                let cursor_cookie = core::mem::take(&mut variant.cursor_cookie);
                let mut partial = variant.partial_entry.take().filter(|partial| partial.cookie == cookie);
                // Cookie 0 starts a new scan.
                let seek = if cookie == 0 {
                    directory.get_position().map_err(kind_error)? != 0
                } else {
                    partial.is_none() && cookie != cursor_cookie as u64
                };
                if seek {
                    directory.set_position(cookie).map_err(kind_error)?;
                }
                let mut position = cookie;
                variant.cursor_cookie = cookie as usize;
                while written < buffer.len() {
                    let (entry, next) = match partial.take() {
                        Some(partial) => (partial.entry, partial.next),
                        None => {
                            let Some(entry) = directory.read().map_err(kind_error)? else { break };
                            (entry, directory.get_position().map_err(kind_error)?)
                        }
                    };
                    variant.cursor_cookie = next as usize;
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
                    // Cookie 0 starts a new scan, which must see the current
                    // entries. A seek to it is short.
                    if fitted < record_length && position != 0 {
                        variant.partial_entry =
                            Some(Box::new(PartialEntry { cookie: position, next, entry }));
                    }
                    position = next;
                }
            }
            guest.write(output, written as WasmUsize).ok_or(Error::Fault)?;
            Ok(())
        })
    }
}
