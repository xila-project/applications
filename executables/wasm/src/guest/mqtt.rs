//! A client of the MQTT device `/devices/network/mqtt_client`.
//!
//! A [`Client`] is one session with one broker. The host connects, sends the
//! keep-alive packets and runs the quality of service handshakes. The guest
//! sends commands and reads events.
//!
//! ```ignore
//! use wasm::mqtt::{Client, Connect, Event, Quality};
//!
//! let mut client = Client::connect(&Connect::new("broker.local"))?;
//! while !matches!(client.wait_event()?, Event::Connected { .. }) {}
//! client.publish("room/temperature", b"21.5", Quality::AtMostOnce, false)?;
//! client.finish()?;
//! ```
//!
//! # A command and an unread event
//!
//! The device holds one command and one event. While an event waits for the
//! guest, the session takes no commands. A guest with one task that only
//! waited for room for its command would then wait for ever, because nothing
//! reads the event. So a command waits for room, but only while no event
//! waits. When an event arrives first, the command fails with
//! [`ErrorKind::WouldBlock`] and has no effect. The next call that reads an
//! event returns this event without a wait. Then send the command again.
//!
//! When there is no room for 30 seconds, the command fails with
//! [`ErrorKind::TimedOut`]. The network can be gone then: the device has no time
//! limit for a connection that takes no more bytes. Drop the client and connect
//! again.
//!
//! A message with a quality above [`Quality::AtMostOnce`] keeps its room until
//! the broker acknowledges it. A later command can wait for this.
//!
//! Read the events also when the guest only publishes. While an event waits,
//! the session sends no keep-alive packets, and the broker can close it.
//!
//! # Limits
//!
//! - A command has no result of its own. When the broker refuses it, the
//!   session ends with [`Event::Disconnected`].
//! - The size of a command and of a message depends on the buffers of the
//!   device, 1 KiB each by default. A command that is too long fails.
//! - After [`Client::finish`], a message with [`Quality::AtLeastOnce`] was sent,
//!   but its acknowledgement can be missing.
//! - Do not call [`Client::finish`] directly after a publication with
//!   [`Quality::ExactlyOnce`]. The session ends without a wait for the
//!   handshake, and the broker can then drop the message. No event tells that
//!   the handshake is complete (xila-project/core#1276), so keep the session
//!   open.

extern crate std;

use super::device_file::set_waiting;
use mqtt_frames::{Command, DEVICE_PATH, Error, EventReader, NO_IDENTIFIER};
pub use mqtt_frames::{
    Connect, DEFAULT_PORT, DEFAULT_SECURE_PORT, Event, Message, Protocol, Quality,
};
use std::{
    fs::{File, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    thread::sleep,
    time::{Duration, Instant},
};

/// The time between two attempts while a call waits with a time limit.
const POLL_INTERVAL: Duration = Duration::from_millis(50);
/// The time between two attempts to send a command.
const COMMAND_INTERVAL: Duration = Duration::from_millis(10);
/// The longest wait for room for a command.
const COMMAND_LIMIT: Duration = Duration::from_secs(30);

/// A session with a broker. The host ends the session when the client drops.
pub struct Client {
    file: File,
    reader: EventReader,
    /// The reader holds a complete event that the guest did not get yet.
    event_waits: bool,
}

fn input_output_error(error: Error) -> io::Error {
    match error {
        Error::TooLong => ErrorKind::InvalidInput,
        Error::OutOfMemory => ErrorKind::OutOfMemory,
        Error::InvalidEvent => ErrorKind::InvalidData,
    }
    .into()
}

impl Client {
    /// Opens the device and starts to connect. [`Event::Connected`] reports
    /// that the broker accepted the session. Send commands after it.
    pub fn connect(options: &Connect<'_>) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(DEVICE_PATH)?;
        set_waiting(&file, false)?;
        let mut client = Self {
            file,
            reader: EventReader::default(),
            event_waits: false,
        };
        client.send(&Command::Connect(*options))?;
        Ok(client)
    }

    /// Asks for the messages that `filter` selects. The broker lowers the
    /// quality of a message to `maximum_quality`.
    pub fn subscribe(&mut self, filter: &str, maximum_quality: Quality) -> io::Result<()> {
        self.send(&Command::Subscribe {
            identifier: NO_IDENTIFIER,
            filter,
            maximum_quality,
        })
    }

    pub fn unsubscribe(&mut self, filter: &str) -> io::Result<()> {
        self.send(&Command::Unsubscribe {
            identifier: NO_IDENTIFIER,
            filter,
        })
    }

    /// Publishes a message. With `retain`, the broker keeps it for later
    /// subscribers.
    pub fn publish(
        &mut self,
        topic: &str,
        payload: &[u8],
        quality: Quality,
        retain: bool,
    ) -> io::Result<()> {
        self.send(&Command::Publish {
            identifier: NO_IDENTIFIER,
            topic,
            payload,
            quality,
            retain,
        })
    }

    /// Sends the commands that the device holds, then ends the session.
    /// Messages that arrive meanwhile are dropped.
    pub fn finish(mut self) -> io::Result<()> {
        while let Err(error) = self.send(&Command::Disconnect) {
            if error.kind() != ErrorKind::WouldBlock {
                return Err(error);
            }
            self.wait_event()?;
        }
        loop {
            if let Event::Disconnected { error } = self.wait_event()? {
                return match error {
                    None => Ok(()),
                    Some(_) => Err(ErrorKind::ConnectionAborted.into()),
                };
            }
        }
    }

    /// Returns an event that is ready, or `None`. It does not wait.
    pub fn poll_event(&mut self) -> io::Result<Option<Event<'_>>> {
        if !self.receive()? {
            return Ok(None);
        }
        self.take_event().map(Some)
    }

    /// Waits for the next event. The host suspends the guest, so the wait
    /// uses no processor time.
    ///
    /// After [`Event::Disconnected`], it fails with
    /// [`ErrorKind::UnexpectedEof`].
    pub fn wait_event(&mut self) -> io::Result<Event<'_>> {
        set_waiting(&self.file, true)?;
        let result = loop {
            match self.receive() {
                // A host that cannot suspend the guest answers at once.
                Ok(false) => sleep(POLL_INTERVAL),
                result => break result,
            }
        };
        set_waiting(&self.file, false)?;
        result?;
        self.take_event()
    }

    /// Waits for the next event until `limit` passes, then returns `None`. It
    /// asks the device 20 times each second. Prefer [`Self::wait_event`] when
    /// the guest has nothing else to do.
    pub fn wait_event_for(&mut self, limit: Duration) -> io::Result<Option<Event<'_>>> {
        let start = Instant::now();
        while !self.receive()? {
            let Some(rest) = limit.checked_sub(start.elapsed()) else {
                return Ok(None);
            };
            sleep(rest.min(POLL_INTERVAL));
        }
        self.take_event().map(Some)
    }

    fn take_event(&mut self) -> io::Result<Event<'_>> {
        self.event_waits = false;
        self.reader.event().map_err(input_output_error)
    }

    fn send(&mut self, command: &Command<'_>) -> io::Result<()> {
        let frame = command.encode().map_err(input_output_error)?;
        let start = Instant::now();
        loop {
            // One write carries one frame. The descriptor does not wait: a
            // write that waits can move a part of a long frame only, and the
            // device refuses a part.
            match self.file.write(&frame) {
                Ok(count) if count == frame.len() => return Ok(()),
                Ok(_) => return Err(ErrorKind::WriteZero.into()),
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    if self.receive()? {
                        return Err(error);
                    }
                    if start.elapsed() >= COMMAND_LIMIT {
                        return Err(ErrorKind::TimedOut.into());
                    }
                    sleep(COMMAND_INTERVAL);
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// Reads until the reader holds a complete event. Returns `false` when the
    /// device has no more bytes now. The bytes of a partial event stay in the
    /// reader.
    fn receive(&mut self) -> io::Result<bool> {
        if self.event_waits {
            return Ok(true);
        }
        loop {
            let buffer = self.reader.buffer().map_err(input_output_error)?;
            match self.file.read(buffer) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(count) => {
                    if self.reader.advance(count) {
                        self.event_waits = true;
                        return Ok(true);
                    }
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(false),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
    }
}
