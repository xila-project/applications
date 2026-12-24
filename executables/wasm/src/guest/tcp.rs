//! A client of the TCP device `/devices/network/tcp_client`.
//!
//! A [`Client`] is one connection to one server. The host resolves the name
//! and connects. The guest reads and writes the bytes with [`Read`] and
//! [`Write`]. The host closes the connection when the client drops, and still
//! sends the bytes that it accepted.
//!
//! ```ignore
//! use std::{io::{Read, Write}, time::{Duration, Instant}};
//! use wasm::tcp::Client;
//!
//! let limit = Duration::from_secs(2);
//! let mut client = Client::connect("192.168.1.50", 502, limit)?;
//! client.set_deadline(Instant::now() + limit);
//! client.write_all(b"question")?;
//! let mut answer = [0; 6];
//! client.read_exact(&mut answer)?;
//! ```
//!
//! # Time limit
//!
//! A deadline ends each call that waits, so a silent server cannot block a
//! guest with one task. The deadline does not move with the bytes that arrive:
//! a server that sends one byte at a time cannot extend it. After
//! [`Client::connect`], the deadline is the end of the limit of the connection.
//! Set a new one before each exchange.
//!
//! # Errors
//!
//! | Error | Cause |
//! |---|---|
//! | [`ErrorKind::NotFound`] | The host has no TCP device. |
//! | [`ErrorKind::PermissionDenied`] | The user of the guest cannot open the device. |
//! | [`ErrorKind::InvalidInput`] | The host is empty or longer than 240 bytes, the port is zero, or the limit is zero or longer than 49 days. |
//! | [`ErrorKind::NetworkDown`], [`ErrorKind::HostUnreachable`] | The board has no network or no route to the server. |
//! | An input/output error (`EIO`) | The name does not resolve. |
//! | [`ErrorKind::ResourceBusy`] | The host cannot start the connection now. |
//! | [`ErrorKind::ConnectionRefused`] | No program listens on the port of the server. |
//! | [`ErrorKind::ConnectionReset`] | The server ended an open connection. |
//! | [`ErrorKind::TimedOut`] | The time limit or the deadline passed. |
//!
//! A read returns zero bytes after the server closed its side, and
//! [`Read::read_exact`] then fails with [`ErrorKind::UnexpectedEof`].
//!
//! # Limits
//!
//! - The connection is plain. The device has no Transport Layer Security.
//! - Only the owner and the group of the device can open it.
//! - Each connection uses about 2.5 KiB of the memory of the host. After the
//!   drop, the host keeps this memory until the server closes its side, for at
//!   most 15 seconds. The host does not limit the number of connections. Wait
//!   before you connect again after an error.

extern crate std;

use super::device_file::set_waiting;
use device::tcp_client::{CONNECT, ConnectParameters};
use file_system::ControlCommand;
use std::{
    fs::{File, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    os::fd::AsRawFd,
    thread::sleep,
    time::{Duration, Instant},
};

/// The device node. Each opening is at most one connection.
pub const DEVICE_PATH: &str = "/devices/network/tcp_client";
/// The time between two attempts while a call waits.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// The host reads the input of a control command at a multiple of 16.
#[repr(align(16))]
struct Aligned(ConnectParameters);

/// A connection to a server.
pub struct Client {
    file: File,
    deadline: Instant,
}

impl Client {
    /// Connects to `host`, a name or an address. The name resolution and the
    /// connection together take `limit` at most. The host suspends the guest,
    /// so the wait uses no processor time.
    pub fn connect(host: &str, port: u16, limit: Duration) -> io::Result<Self> {
        let parameters = u32::try_from(limit.as_millis())
            .ok()
            .and_then(|limit| ConnectParameters::new(host, port, limit))
            .ok_or(ErrorKind::InvalidInput)?;
        let deadline = Instant::now() + limit;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(DEVICE_PATH)?;
        let mut client = Self { file, deadline };
        let input = Aligned(parameters);
        client
            // The device ignores the parameters of a repeated command.
            .wait(|file| control(file, &input))
            .map_err(|error| match error.kind() {
                // An open connection does not exist yet, so this is a refusal.
                ErrorKind::ConnectionReset => ErrorKind::ConnectionRefused.into(),
                _ => error,
            })?;
        set_waiting(&client.file, false)?;
        Ok(client)
    }

    /// Ends each later call that still waits at `deadline`. When it is in the
    /// past, a call tries one time and does not wait.
    pub fn set_deadline(&mut self, deadline: Instant) {
        self.deadline = deadline;
    }

    /// Repeats `operation` while the device is not ready.
    fn wait<T>(&mut self, mut operation: impl FnMut(&mut File) -> io::Result<T>) -> io::Result<T> {
        loop {
            match operation(&mut self.file) {
                Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                result => return result,
            }
            let rest = self.deadline.saturating_duration_since(Instant::now());
            if rest.is_zero() {
                return Err(ErrorKind::TimedOut.into());
            }
            sleep(rest.min(POLL_INTERVAL));
        }
    }
}

fn control(file: &File, input: &Aligned) -> io::Result<()> {
    let mut output = [0_u128; 0];
    // SAFETY: both spans are in guest memory, aligned to 16 bytes and
    // separate, and the output is empty.
    let status = unsafe {
        super::fd_control(
            file.as_raw_fd(),
            CONNECT::IDENTIFIER.raw(),
            (&raw const input.0).cast(),
            size_of::<ConnectParameters>() as u32,
            output.as_mut_ptr().cast(),
            0,
        )
    };
    match status {
        0 => Ok(()),
        error => Err(io::Error::from_raw_os_error(error)),
    }
}

/// `Ok(0)` means that the server closed its side.
impl Read for Client {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.wait(|file| file.read(buffer))
    }
}

/// A write can take a part of the bytes only. `write_all` sends the rest.
impl Write for Client {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.wait(|file| file.write(buffer))
    }

    /// The host sends the bytes without a delay, so this does nothing.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
