//! Positioned I/O: `fd_pread`, `fd_pwrite` and `fd_tell`.

use xila::file_system::Position;

use crate::{
    define_wasi_module,
    host::{
        translation::{GuestMemory, GuestPointer, WasiVector, WasmUsize},
        wasi::{
            Error, WasiCaller,
            context::{FileSystemItem, WasiContext},
            error::{CombinedError, kind_error, status, wrap_function},
            limits::{MAXIMUM_IO_BYTES, MAXIMUM_IOVECS},
            rights::right,
            vector_snapshot::snapshot_vectors,
        },
    },
};

/// The file behind `fd`, if it has a position of its own. Standard streams are
/// not seekable (`ESPIPE`); directories are `EISDIR`.
fn positioned(
    wasi: &mut WasiContext,
    fd: i32,
) -> Result<&mut xila::virtual_file_system::SynchronousFile<'static>, Error> {
    if matches!(
        wasi.files
            .get(&(fd as u32))
            .map(|descriptor| &descriptor.item),
        Some(
            FileSystemItem::StandardInput(_)
                | FileSystemItem::StandardOutput(_)
                | FileSystemItem::StandardError(_)
        )
    ) {
        return Err(Error::Spipe);
    }
    wasi.file(fd)
}

/// Shared body of `fd_pread` and `fd_pwrite`.
///
/// Every iovec and the output pointer are validated and copied before any byte
/// moves (see `snapshot_vectors`), so a bad guest pointer never leaves half an
/// operation behind. At most
/// `MAXIMUM_IOVECS` vectors and `MAXIMUM_IO_BYTES` bytes are processed per
/// call; the rest is left to later calls through the short count WASI allows.
/// Data goes straight between guest memory and the file: nothing is
/// allocated, and the descriptor's own cursor is never read or moved. As in
/// POSIX, an error after some bytes were transferred reports the partial count
/// instead.
fn transfer(
    caller: &mut impl WasiCaller,
    fd: i32,
    iovs: WasmUsize,
    count: WasmUsize,
    offset: u64,
    output: WasmUsize,
    write: bool,
) -> Result<(), CombinedError> {
    let needed = if write {
        right::FD_WRITE
    } else {
        right::FD_READ
    } | right::FD_SEEK;
    caller.wasi().require_rights(fd, needed)?;
    let (wasi, bytes) = caller.split()?;
    let mut snapshot = [WasiVector::new(0, 0); MAXIMUM_IOVECS];
    let vectors = snapshot_vectors(bytes, iovs, count, output, &mut snapshot)?;
    positioned(wasi, fd)?;

    let mut total = 0u64;
    for &vector in vectors {
        if total >= MAXIMUM_IO_BYTES as u64 {
            break;
        }
        let position = offset.checked_add(total).ok_or(Error::Overflow)?;
        let start = usize::try_from(vector.buffer).map_err(|_| Error::Fault)?;
        let length = usize::try_from(vector.length)
            .map_err(|_| Error::Fault)?
            .min(MAXIMUM_IO_BYTES - total as usize);
        let end = start.checked_add(length).ok_or(Error::Fault)?;
        let file = wasi.file(fd)?;
        let moved = if write {
            file.write_at(bytes.get(start..end).ok_or(Error::Fault)?, position)
        } else {
            file.read_at(bytes.get_mut(start..end).ok_or(Error::Fault)?, position)
        };
        let moved = match moved {
            Ok(moved) => moved,
            Err(_) if total > 0 => break,
            Err(error) => return Err(kind_error(error).into()),
        };
        total = total.checked_add(moved as u64).ok_or(Error::Overflow)?;
        if moved < end - start {
            break;
        }
    }
    GuestMemory::new(bytes)
        .write(
            GuestPointer::new(output),
            WasmUsize::try_from(total).map_err(|_| Error::Overflow)?,
        )
        .ok_or(Error::Fault)?;
    Ok(())
}

define_wasi_module! {
    module: "wasi_snapshot_preview1";

    fn fd_pread(caller, fd: i32, iovs: WasmUsize, count: WasmUsize, offset: i64, output: WasmUsize) -> i32 {
        status(transfer(caller, fd, iovs, count, offset as u64, output, false))
    }

    fn fd_pwrite(caller, fd: i32, iovs: WasmUsize, count: WasmUsize, offset: i64, output: WasmUsize) -> i32 {
        status(transfer(caller, fd, iovs, count, offset as u64, output, true))
    }

    fn fd_tell(caller, fd: i32, output: WasmUsize) -> i32 {
        wrap_function!({
            caller.wasi().require_rights(fd, right::FD_TELL)?;
            let (wasi, bytes) = caller.split()?;
            let mut guest = GuestMemory::new(bytes);
            guest
                .validate_pointer(GuestPointer::<u64>::new(output))
                .ok_or(Error::Fault)?;
            let position = positioned(wasi, fd)?
                .set_position(&Position::Current(0))
                .map_err(kind_error)?;
            guest
                .write(GuestPointer::new(output), position)
                .ok_or(Error::Fault)?;
            Ok(())
        })
    }
}
