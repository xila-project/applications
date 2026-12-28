//! Safe owners of the native handles, and the deadline of a connection.

use core::{ffi::c_void, ptr::null_mut};
use xila_sys::{
    Directory as RawDirectory, File as RawFile, NetworkAddress, PollEntry, Statistics, Status, Tcp,
    TcpListener, XILA_ADDRESS_IPV4, XILA_DIRECTORY_NO_FOLLOW, XILA_KIND_FILE, XILA_OPEN_NO_FOLLOW,
    XILA_OPEN_NON_BLOCKING, XILA_OPEN_READ, XILA_POLL_ERR, XILA_POLL_HUP, XILA_POLL_IN,
    XILA_POLL_OUT, XILA_POLL_TCP, XILA_POLL_TCP_LISTENER, XILA_RIGHT_READ, XILA_SHUTDOWN_WRITE,
    XILA_STATISTICS_NO_FOLLOW, XilaStartup, XilaSystemTable,
};

const NANOSECONDS_PER_MILLISECOND: u64 = 1_000_000;
/// The time between two looks at a state that `poll_wait` cannot wait for.
const LOOK_MILLISECONDS: u64 = 10;
/// The time for the complete request, and then for each step of the answer.
const STEP_MILLISECONDS: u64 = 5_000;
/// The time for the complete exchange: a client that reads slowly but without a
/// stop must not hold the only connection.
const EXCHANGE_MILLISECONDS: u64 = 60_000;
/// The life of a listener. A client that starts a connection and then stays
/// silent occupies the listener, and the host has no limit for this state:
/// https://github.com/xila-project/core/issues/1581.
const LISTENER_MILLISECONDS: u64 = 30_000;

/// No IPv4 address in particular.
const ANY_ADDRESS: NetworkAddress = NetworkAddress {
    family: XILA_ADDRESS_IPV4,
    bytes: [0; 16],
    port: 0,
    reserved: 0,
    scope_id: 0,
};

type Result<T> = core::result::Result<T, Status>;

fn check(status: Status) -> Result<()> {
    (status == Status::Ok).then_some(()).ok_or(status)
}

/// The functions and the capabilities that the host gives to this process.
#[derive(Clone, Copy)]
pub(crate) struct Host<'a> {
    startup: &'a XilaStartup,
    table: &'a XilaSystemTable,
}

impl<'a> Host<'a> {
    /// # Safety
    /// The record is the one that the host gave to the entry, with a table of
    /// this version of the interface.
    pub(crate) unsafe fn new(startup: &'a XilaStartup) -> Self {
        // SAFETY: the entry checked the table.
        let table = unsafe { &*startup.system_table };
        Self { startup, table }
    }

    /// The version of Xila that runs: the major and the minor number.
    pub(crate) fn version(self) -> (u16, u16) {
        ((self.table.version >> 16) as u16, self.table.version as u16)
    }

    /// The time since the start of the device.
    pub(crate) fn milliseconds(self) -> Result<u64> {
        let mut nanoseconds = 0;
        // SAFETY: the output is a local variable.
        check(unsafe { (self.table.time_monotonic)(&mut nanoseconds) })?;
        Ok(nanoseconds / NANOSECONDS_PER_MILLISECOND)
    }

    pub(crate) fn sleep(self, milliseconds: u64) {
        // SAFETY: the function has no pointer.
        unsafe { (self.table.time_sleep)(milliseconds * NANOSECONDS_PER_MILLISECOND) };
    }

    /// Waits at most `limit` milliseconds. Returns 0 if no event occurred.
    fn poll(self, handle: *const c_void, kind: u32, events: u16, limit: u64) -> Result<u16> {
        let mut entry = PollEntry {
            handle,
            kind,
            events,
            revents: 0,
        };
        let mut count = 0;
        // SAFETY: the callers name a live object, and the outputs are local.
        check(unsafe { (self.table.poll_wait)(&mut entry, 1, limit as i32, &mut count) })?;
        Ok(entry.revents)
    }

    pub(crate) fn print_error(self, message: &[u8]) {
        let (stream, mut written) = (self.startup.standard_error, 0);
        let (bytes, length) = (message.as_ptr().cast(), message.len());
        // SAFETY: the host refuses a null stream. Nobody can read a message
        // about an error of this stream.
        unsafe { (self.table.file_write)(stream, bytes, length, &mut written) };
    }

    /// The directory where the paths of the program start. The service supervisor
    /// makes it the home of the user of the service. The handle belongs to the host.
    pub(crate) fn home(self) -> Option<Directory<'a>> {
        (!self.startup.root.is_null()).then_some(Directory {
            host: self,
            pointer: self.startup.root,
            is_owned: false,
        })
    }
}

/// A directory. A path below it cannot leave it, and the functions of this type
/// follow no symbolic link in the last segment. Thus a caller that opens one
/// segment at a time follows none.
pub(crate) struct Directory<'a> {
    host: Host<'a>,
    pointer: *mut RawDirectory,
    is_owned: bool,
}

impl<'a> Directory<'a> {
    /// A directory that exists is not an error, and a later request shows each
    /// other problem.
    pub(crate) fn create_directory(&self, name: &[u8]) {
        let (path, length) = (name.as_ptr().cast(), name.len());
        // SAFETY: the handle is live and the name is readable.
        unsafe { (self.host.table.directory_create)(self.pointer, path, length) };
    }

    pub(crate) fn open_directory(&self, name: &[u8]) -> Result<Directory<'a>> {
        let (table, mut pointer) = (self.host.table, null_mut());
        let (path, length) = (name.as_ptr().cast(), name.len());
        let flags = XILA_RIGHT_READ | XILA_DIRECTORY_NO_FOLLOW;
        // SAFETY: the handle is live, the name is readable and the output is local.
        check(unsafe { (table.directory_open)(self.pointer, path, length, flags, &mut pointer) })?;
        Ok(Directory {
            host: self.host,
            pointer,
            is_owned: true,
        })
    }

    /// Opens a regular file. A pipe or a device could make a read wait without
    /// a limit.
    pub(crate) fn open_file(&self, name: &[u8]) -> Result<File<'a>> {
        let (table, mut pointer) = (self.host.table, null_mut());
        let (path, length) = (name.as_ptr().cast(), name.len());
        let flags = XILA_OPEN_READ | XILA_OPEN_NO_FOLLOW | XILA_OPEN_NON_BLOCKING;
        // SAFETY: as for `open_directory`.
        check(unsafe { (table.file_open)(self.pointer, path, length, flags, &mut pointer) })?;
        let mut file = File {
            host: self.host,
            pointer,
            size: 0,
        };
        let mut statistics = new_statistics();
        // SAFETY: the file is live and the output is local.
        check(unsafe { (table.file_get_statistics)(pointer, &mut statistics) })?;
        if statistics.kind != XILA_KIND_FILE {
            return Err(Status::InvalidArgument);
        }
        file.size = statistics.file_size;
        Ok(file)
    }

    pub(crate) fn has_entry(&self, name: &[u8]) -> bool {
        let (table, mut statistics) = (self.host.table, new_statistics());
        let (path, length) = (name.as_ptr().cast(), name.len());
        let flags = XILA_STATISTICS_NO_FOLLOW;
        // SAFETY: as for `open_directory`.
        let status = unsafe {
            (table.directory_get_statistics)(self.pointer, path, length, flags, &mut statistics)
        };
        status == Status::Ok
    }
}

fn new_statistics() -> Statistics {
    Statistics {
        size: size_of::<Statistics>() as u32,
        ..Statistics::default()
    }
}

impl Drop for Directory<'_> {
    fn drop(&mut self) {
        if self.is_owned {
            // SAFETY: this value owns the live handle.
            unsafe { (self.host.table.directory_close)(self.pointer) };
        }
    }
}

pub(crate) struct File<'a> {
    host: Host<'a>,
    pointer: *mut RawFile,
    pub(crate) size: u64,
}

impl File<'_> {
    /// Returns 0 at the end of the file.
    pub(crate) fn read(&mut self, buffer: &mut [u8]) -> Result<usize> {
        let (bytes, size, mut count) = (buffer.as_mut_ptr().cast(), buffer.len(), 0);
        // SAFETY: the file is live and the buffer is writable.
        check(unsafe { (self.host.table.file_read)(self.pointer, bytes, size, &mut count) })?;
        Ok(count)
    }
}

impl Drop for File<'_> {
    fn drop(&mut self) {
        // SAFETY: this value owns the live handle.
        unsafe { (self.host.table.file_close)(self.pointer) };
    }
}

/// The socket that waits for a client. During an exchange, the host holds one
/// more client and refuses each other one.
pub(crate) struct Listener<'a> {
    host: Host<'a>,
    pointer: *mut TcpListener,
}

impl<'a> Listener<'a> {
    /// Listens on `port` of the IPv4 addresses of the first interface that is up.
    pub(crate) fn new(host: Host<'a>, port: u16) -> Result<Self> {
        let address = NetworkAddress {
            port,
            ..ANY_ADDRESS
        };
        let mut pointer = null_mut();
        // SAFETY: the host refuses a null capability, and the output is local.
        check(unsafe { (host.table.tcp_listen)(host.startup.network, &address, &mut pointer) })?;
        Ok(Self { host, pointer })
    }

    /// Waits for a client. After an error, also after the end of the time, the
    /// caller must replace the listener.
    pub(crate) fn accept(&self) -> Result<Connection<'a>> {
        let (handle, kind) = (self.pointer.cast_const().cast(), XILA_POLL_TCP_LISTENER);
        let limit = LISTENER_MILLISECONDS;
        if self.host.poll(handle, kind, XILA_POLL_IN, limit)? & XILA_POLL_IN == 0 {
            return Err(Status::TimedOut);
        }
        let (now, mut pointer) = (self.host.milliseconds()?, null_mut());
        // SAFETY: the listener is live and the output is local.
        check(unsafe { (self.host.table.tcp_accept)(self.pointer, &mut pointer) })?;
        Ok(Connection {
            host: self.host,
            pointer,
            deadline: now + STEP_MILLISECONDS,
            end: now + EXCHANGE_MILLISECONDS,
        })
    }
}

impl Drop for Listener<'_> {
    fn drop(&mut self) {
        // SAFETY: this value owns the live handle.
        unsafe { (self.host.table.tcp_listener_close)(self.pointer) };
    }
}

/// A client. Each wait ends at the deadline, so a client that is slow or silent
/// cannot hold the service. A drop resets the connection: the client then knows
/// that an answer is not complete.
pub(crate) struct Connection<'a> {
    host: Host<'a>,
    pointer: *mut Tcp,
    /// The end of the present step.
    deadline: u64,
    /// The end of the exchange.
    end: u64,
}

impl Connection<'_> {
    /// Starts the time of the next step, because the client made progress.
    fn start_step(&mut self) -> Option<()> {
        let now = self.host.milliseconds().ok()?;
        self.deadline = self.end.min(now + STEP_MILLISECONDS);
        Some(())
    }

    /// Waits for `events`. Returns the events that occurred, or `None` after the
    /// deadline or a reset.
    fn poll(&self, events: u16) -> Option<u16> {
        let left = self.deadline.checked_sub(self.host.milliseconds().ok()?)?;
        if left == 0 {
            return None;
        }
        let handle = self.pointer.cast_const().cast();
        let events = self.host.poll(handle, XILA_POLL_TCP, events, left).ok()?;
        (events & XILA_POLL_ERR == 0).then_some(events)
    }

    /// Whether the connection still exists. It ends after the client confirms
    /// that it has all the bytes and the end of the answer.
    fn exists(&self) -> bool {
        let mut address = ANY_ADDRESS;
        // SAFETY: the socket is live and the output is local.
        unsafe { (self.host.table.tcp_peer_address)(self.pointer, &mut address) == Status::Ok }
    }

    /// Reads some bytes. Returns `None` if the client sends no more.
    pub(crate) fn receive(&mut self, buffer: &mut [u8]) -> Option<usize> {
        if self.poll(XILA_POLL_IN)? & XILA_POLL_IN == 0 {
            return None;
        }
        let (bytes, size, mut count) = (buffer.as_mut_ptr().cast(), buffer.len(), 0);
        // SAFETY: the socket is live and the buffer is writable.
        let status =
            unsafe { (self.host.table.tcp_receive)(self.pointer, bytes, size, &mut count) };
        (status == Status::Ok && count != 0).then_some(count)
    }

    /// Sends all the bytes. Returns `None` if the client did not take them.
    pub(crate) fn send(&mut self, mut bytes: &[u8]) -> Option<()> {
        self.start_step()?;
        while !bytes.is_empty() {
            if self.poll(XILA_POLL_OUT)? & XILA_POLL_OUT == 0 {
                // The client ended its side, and the send buffer is full.
                if !self.exists() {
                    return None;
                }
                self.host.sleep(LOOK_MILLISECONDS);
                continue;
            }
            let (part, size, mut count) = (bytes.as_ptr().cast(), bytes.len(), 0);
            // SAFETY: the socket is live and the bytes are readable.
            check(unsafe { (self.host.table.tcp_send)(self.pointer, part, size, &mut count) })
                .ok()?;
            bytes = bytes.get(count..)?;
            self.start_step()?;
        }
        Some(())
    }

    /// Ends the answer, and waits until the client has it. The close function of
    /// the host discards the bytes that are still in the send buffer.
    pub(crate) fn finish(mut self) -> Option<()> {
        // A client can end its side before the answer. The host then reports the
        // same event before and after the client has all the bytes.
        let has_ended = self.poll(XILA_POLL_OUT)? & XILA_POLL_HUP != 0;
        // The last progress that the host shows: the send buffer has space again.
        self.start_step()?;
        // SAFETY: the socket is live.
        check(unsafe { (self.host.table.tcp_shutdown)(self.pointer, XILA_SHUTDOWN_WRITE) }).ok()?;
        loop {
            if has_ended {
                if !self.exists() {
                    return Some(());
                }
                self.poll(0)?;
                self.host.sleep(LOOK_MILLISECONDS);
            } else {
                // A client that sends more than its request would get a reset,
                // which can destroy the answer.
                self.receive(&mut [0; 64])?;
            }
        }
    }
}

impl Drop for Connection<'_> {
    fn drop(&mut self) {
        // SAFETY: this value owns the live handle.
        unsafe { (self.host.table.tcp_close)(self.pointer) };
    }
}
