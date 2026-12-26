//! Serves the files of one directory and `/status` over HTTP, one connection
//! at a time. The program allocates no memory: see the README for its limits.
#![no_std]

mod exchange;
mod host;
mod site;

use host::{Host, Listener};
use xila_sys::{Status, XilaStartup};

/// The directory of the files, in the home of the service.
const SITE: &[u8] = b"site";
const PORT: u16 = 80;
/// The delay before the next attempt while the network is down.
const PAUSE_MILLISECONDS: u64 = 1000;
const ERROR_PAUSE_MILLISECONDS: u64 = 100;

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
    loop {
        let listener = match Listener::new(host, PORT) {
            Ok(listener) => listener,
            // A device can start its services before its network.
            Err(Status::NetworkDown) => {
                host.sleep(PAUSE_MILLISECONDS);
                continue;
            }
            Err(_) => {
                host.print_error(b"web_server: cannot listen on port 80\n");
                return 1;
            }
        };
        let error = loop {
            match listener.accept() {
                Ok(connection) => exchange::serve(host, &home, connection),
                Err(error) => break error,
            }
        };
        // An error that repeats must not hold the processor.
        if error != Status::TimedOut {
            host.sleep(ERROR_PAUSE_MILLISECONDS);
        }
    }
}
