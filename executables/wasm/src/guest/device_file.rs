//! Descriptors of device nodes that the guest uses without a wait.

extern crate std;

use std::{fs::File, io, os::fd::AsRawFd};

/// Selects whether the calls on the descriptor of `file` wait for the device.
pub(super) fn set_waiting(file: &File, waiting: bool) -> io::Result<()> {
    #[link(wasm_import_module = "wasi_snapshot_preview1")]
    unsafe extern "C" {
        fn fd_fdstat_set_flags(fd: i32, flags: i32) -> i32;
    }
    /// The Preview 1 descriptor flag `NONBLOCK`.
    const NON_BLOCKING: i32 = 1 << 2;

    let flags = if waiting { 0 } else { NON_BLOCKING };
    // SAFETY: the call takes two integers and no guest memory.
    match unsafe { fd_fdstat_set_flags(file.as_raw_fd(), flags) } {
        0 => Ok(()),
        error => Err(io::Error::from_raw_os_error(error)),
    }
}
