//! Serves the files of one directory and `/status` over HTTP, one connection
//! at a time. The program allocates no memory: see the README for its limits.
#![cfg_attr(not(test), no_std)]

mod exchange;
mod host;
mod site;

use host::{Host, Listener};
use xila_sys::XilaStartup;

/// The directory of the files, in the home of the service.
const SITE: &[u8] = b"site";
const PORT: u16 = 80;
/// The time for a complete exchange: the request, the answer and the end of the
/// connection.
const LIMIT_MILLISECONDS: u64 = 5000;
/// The delay before the next attempt after the host refused a connection.
const PAUSE_MILLISECONDS: u64 = 100;

/// Runs the service. It returns only if it cannot start.
///
/// # Safety
/// `startup` is the validated record of the host, as `xila_sys::entry!` gives
/// it. Its capabilities live until this function returns.
pub unsafe fn run(startup: *const XilaStartup) -> i32 {
    // SAFETY: the caller gives a valid record.
    let host = unsafe { Host::new(&*startup) };
    let Some(home) = host.home() else {
        host.print_error(b"web_server: the service has no home directory\n");
        return 1;
    };
    // The administrator then only copies the files.
    home.create_directory(SITE);
    let listener = match Listener::new(host, PORT) {
        Ok(listener) => listener,
        Err(_) => {
            host.print_error(
                b"web_server: cannot listen on port 80, which needs the network right listen\n",
            );
            return 1;
        }
    };
    loop {
        // A client that leaves before this call is an error of `accept` too.
        match listener.accept(LIMIT_MILLISECONDS) {
            Ok(connection) => exchange::serve(host, &home, connection),
            Err(_) => host.sleep(PAUSE_MILLISECONDS),
        }
    }
}
