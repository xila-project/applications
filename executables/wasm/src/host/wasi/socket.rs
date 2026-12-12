//! Preview 1 socket imports.
//!
//! Preview 1 has no way to create a socket: it can only operate on sockets the
//! host pre-opened, and Xila pre-opens none. These imports exist so guests
//! that reference them link, and they classify the descriptor exactly as a
//! host without sockets must: `EBADF` for a descriptor that is not open,
//! `ENOTSOCK` for one that is open but is no socket. No argument beyond the
//! descriptor is looked at, because no call can get past that check.
//!
//! Future work: Core's network subsystem is reachable as
//! `ExecutableContext::network_manager`. Pre-opening a listening socket would
//! add a socket variant to `FileSystemItem` (and its `fd_fdstat_get` filetype),
//! after which these imports validate `flags`/`how` and drive that subsystem.

use crate::{
    define_wasi_module,
    host::{
        translation::WasmUsize,
        wasi::{Error, WasiCaller},
    },
};

fn not_a_socket(caller: &mut impl WasiCaller, fd: i32) -> i32 {
    if caller.wasi().files.contains_key(&(fd as u32)) {
        Error::Notsock
    } else {
        Error::Badf
    }
    .into()
}

define_wasi_module! {
    module: "wasi_snapshot_preview1";

    fn sock_accept(caller, fd: i32, _flags: i32, _accepted: WasmUsize) -> i32 {
        Ok(not_a_socket(caller, fd))
    }

    fn sock_recv(caller, fd: i32, _iovs: WasmUsize, _count: WasmUsize, _flags: i32, _received: WasmUsize, _output_flags: WasmUsize) -> i32 {
        Ok(not_a_socket(caller, fd))
    }

    fn sock_send(caller, fd: i32, _iovs: WasmUsize, _count: WasmUsize, _flags: i32, _sent: WasmUsize) -> i32 {
        Ok(not_a_socket(caller, fd))
    }

    fn sock_shutdown(caller, fd: i32, _how: i32) -> i32 {
        Ok(not_a_socket(caller, fd))
    }
}
