//! Command and event frames of the MQTT client device
//! `/devices/network/mqtt_client`.
//!
//! The guest API and the shell share this code. It does no input or output:
//! [`Command::encode`] builds the bytes of one write, and [`EventReader`]
//! collects the bytes of the reads. Core defines the layouts in
//! [`device::mqtt`].

#![no_std]

extern crate alloc;

use alloc::vec::Vec;
use core::num::NonZeroU16;
use device::mqtt::{
    ABI_VERSION, COMMAND_CONNECT, COMMAND_DISCONNECT, COMMAND_PUBLISH, COMMAND_SUBSCRIBE,
    COMMAND_UNSUBSCRIBE, CONNECT_CLEAN_SESSION, CONNECT_TLS, EVENT_COMPLETED, EVENT_CONNECTED,
    EVENT_DISCONNECTED, EVENT_MESSAGE, HEADER_SIZE, PROTOCOL_3_1_1, PROTOCOL_5,
    PUBLISH_QUALITY_MASK, PUBLISH_RETAIN,
};

/// The identifier of a command that needs no [`Event::Completed`].
pub use device::mqtt::NO_IDENTIFIER;

/// The device node. Each opening is one session with one broker.
pub const DEVICE_PATH: &str = "/devices/network/mqtt_client";
/// The usual port of a broker without Transport Layer Security.
pub const DEFAULT_PORT: u16 = 1883;
/// The usual port of a broker with Transport Layer Security.
pub const DEFAULT_SECURE_PORT: u16 = 8883;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// A field is longer than its length field can hold.
    TooLong,
    OutOfMemory,
    /// The device sent an event that this library does not know.
    InvalidEvent,
}

/// The MQTT quality of service.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Quality {
    #[default]
    AtMostOnce = 0,
    AtLeastOnce = 1,
    ExactlyOnce = 2,
}

impl Quality {
    pub const fn from_number(number: u8) -> Option<Self> {
        match number {
            0 => Some(Self::AtMostOnce),
            1 => Some(Self::AtLeastOnce),
            2 => Some(Self::ExactlyOnce),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Protocol {
    #[default]
    Version3_1_1,
    Version5,
}

/// The broker and the options of a session.
#[derive(Clone, Copy)]
pub struct Connect<'a> {
    pub host: &'a str,
    pub port: u16,
    /// Connect with Transport Layer Security.
    pub secure: bool,
    pub protocol: Protocol,
    /// Ask the broker to forget an earlier session of this client.
    pub clean_session: bool,
    /// Seconds between two keep-alive packets. Zero sends none.
    pub keep_alive: u16,
    /// Two clients of one broker need different identifiers. With an empty
    /// identifier the broker selects one.
    pub client_identifier: &'a str,
    pub user_name: &'a str,
    /// The device refuses a password without a user name.
    pub password: &'a [u8],
}

impl<'a> Connect<'a> {
    /// A clean MQTT 3.1.1 session without credentials on the usual port.
    pub const fn new(host: &'a str) -> Self {
        Self {
            host,
            port: DEFAULT_PORT,
            secure: false,
            protocol: Protocol::Version3_1_1,
            clean_session: true,
            keep_alive: 60,
            client_identifier: "",
            user_name: "",
            password: b"",
        }
    }
}

/// The program selects each `identifier`. The device returns it in
/// [`Event::Completed`], and does not check that it is unique.
#[derive(Clone, Copy)]
pub enum Command<'a> {
    Connect(Connect<'a>),
    Subscribe {
        identifier: u16,
        filter: &'a str,
        maximum_quality: Quality,
    },
    Unsubscribe {
        identifier: u16,
        filter: &'a str,
    },
    Publish {
        identifier: u16,
        topic: &'a str,
        payload: &'a [u8],
        quality: Quality,
        retain: bool,
    },
    Disconnect,
}

impl Command<'_> {
    /// The identifier that the program selected.
    pub const fn identifier(&self) -> u16 {
        match *self {
            Self::Subscribe { identifier, .. }
            | Self::Unsubscribe { identifier, .. }
            | Self::Publish { identifier, .. } => identifier,
            Self::Connect(_) | Self::Disconnect => NO_IDENTIFIER,
        }
    }

    /// Builds the frame. The caller gives it to the device in one write.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        match *self {
            Self::Connect(connect) => {
                let mut flags = 0;
                if connect.clean_session {
                    flags |= CONNECT_CLEAN_SESSION;
                }
                if connect.secure {
                    flags |= CONNECT_TLS;
                }
                let protocol = match connect.protocol {
                    Protocol::Version3_1_1 => PROTOCOL_3_1_1,
                    Protocol::Version5 => PROTOCOL_5,
                };
                let [host, identifier, user_name, password] = [
                    connect.host.as_bytes(),
                    connect.client_identifier.as_bytes(),
                    connect.user_name.as_bytes(),
                    connect.password,
                ];
                frame(
                    COMMAND_CONNECT,
                    &[
                        &ABI_VERSION.to_le_bytes(),
                        &[protocol, flags],
                        &connect.keep_alive.to_le_bytes(),
                        &connect.port.to_le_bytes(),
                        // The reserved field.
                        &[0; 2],
                        &short_length(host)?,
                        host,
                        &short_length(identifier)?,
                        identifier,
                        &short_length(user_name)?,
                        user_name,
                        &short_length(password)?,
                        password,
                    ],
                )
            }
            Self::Subscribe {
                identifier,
                filter,
                maximum_quality,
            } => frame(
                COMMAND_SUBSCRIBE,
                &[
                    &identifier.to_le_bytes(),
                    &[maximum_quality as u8],
                    filter.as_bytes(),
                ],
            ),
            Self::Unsubscribe { identifier, filter } => frame(
                COMMAND_UNSUBSCRIBE,
                &[&identifier.to_le_bytes(), filter.as_bytes()],
            ),
            Self::Publish {
                identifier,
                topic,
                payload,
                quality,
                retain,
            } => {
                let retain = if retain { PUBLISH_RETAIN } else { 0 };
                let length = u16::try_from(topic.len()).map_err(|_| Error::TooLong)?;
                frame(
                    COMMAND_PUBLISH,
                    &[
                        &identifier.to_le_bytes(),
                        &[quality as u8 | retain],
                        &length.to_le_bytes(),
                        topic.as_bytes(),
                        payload,
                    ],
                )
            }
            Self::Disconnect => frame(COMMAND_DISCONNECT, &[]),
        }
    }
}

fn short_length(field: &[u8]) -> Result<[u8; 1], Error> {
    u8::try_from(field.len())
        .map(|length| [length])
        .map_err(|_| Error::TooLong)
}

fn frame(kind: u8, parts: &[&[u8]]) -> Result<Vec<u8>, Error> {
    let length = parts.iter().map(|part| part.len()).sum::<usize>();
    let field = u16::try_from(length).map_err(|_| Error::TooLong)?;
    let mut frame = Vec::new();
    // The exact size also means that a password is never left in a smaller
    // allocation that the vector outgrew.
    frame
        .try_reserve_exact(HEADER_SIZE + length)
        .map_err(|_| Error::OutOfMemory)?;
    frame.push(kind);
    frame.extend_from_slice(&field.to_le_bytes());
    for part in parts {
        frame.extend_from_slice(part);
    }
    Ok(frame)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Message<'a> {
    pub topic: &'a str,
    pub payload: &'a [u8],
    pub quality: Quality,
    /// The broker kept this message from before the subscription.
    pub retained: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event<'a> {
    /// The broker accepted the session.
    Connected {
        session_resumed: bool,
    },
    Message(Message<'a>),
    /// The broker accepted the command with this identifier. A publication with
    /// [`Quality::AtMostOnce`] is complete when the client sent it.
    Completed {
        identifier: u16,
    },
    /// The session ended. This is the last event.
    Disconnected {
        /// The number of the I/O error kind of Core, or `None` after a
        /// disconnect command.
        error: Option<NonZeroU16>,
    },
}

/// Collects one event frame at a time from reads of any length.
///
/// Read into [`Self::buffer`], then give the number of bytes to
/// [`Self::advance`]. When it returns `true`, [`Self::event`] is the event.
/// The next call of [`Self::buffer`] starts the next frame in the same
/// allocation, which grows to the largest event of the session.
#[derive(Default)]
pub struct EventReader {
    frame: Vec<u8>,
    filled: usize,
}

impl EventReader {
    /// The length of the frame that arrives, as far as its bytes tell.
    fn expected(&self) -> usize {
        match self.frame.get(..self.filled) {
            Some([_, low, high, ..]) => {
                HEADER_SIZE + usize::from(u16::from_le_bytes([*low, *high]))
            }
            _ => HEADER_SIZE,
        }
    }

    fn is_complete(&self) -> bool {
        self.filled >= HEADER_SIZE && self.filled == self.expected()
    }

    /// The space for the next read. It is never empty.
    pub fn buffer(&mut self) -> Result<&mut [u8], Error> {
        if self.is_complete() {
            self.filled = 0;
        }
        let expected = self.expected();
        self.frame.truncate(expected);
        self.frame
            .try_reserve_exact(expected - self.frame.len())
            .map_err(|_| Error::OutOfMemory)?;
        self.frame.resize(expected, 0);
        Ok(&mut self.frame[self.filled..])
    }

    /// Records that a read put `count` bytes into [`Self::buffer`]. Returns
    /// whether the event is complete.
    pub fn advance(&mut self, count: usize) -> bool {
        self.filled = (self.filled + count).min(self.frame.len());
        self.is_complete()
    }

    /// The complete event.
    pub fn event(&self) -> Result<Event<'_>, Error> {
        if !self.is_complete() {
            return Err(Error::InvalidEvent);
        }
        match (self.frame[0], &self.frame[HEADER_SIZE..self.filled]) {
            (EVENT_CONNECTED, &[resumed]) => Ok(Event::Connected {
                session_resumed: resumed != 0,
            }),
            (EVENT_MESSAGE, &[flags, low, high, ref rest @ ..]) => {
                let (topic, payload) = rest
                    .split_at_checked(usize::from(u16::from_le_bytes([low, high])))
                    .ok_or(Error::InvalidEvent)?;
                Ok(Event::Message(Message {
                    topic: core::str::from_utf8(topic).map_err(|_| Error::InvalidEvent)?,
                    payload,
                    quality: Quality::from_number(flags & PUBLISH_QUALITY_MASK)
                        .ok_or(Error::InvalidEvent)?,
                    retained: flags & PUBLISH_RETAIN != 0,
                }))
            }
            (EVENT_COMPLETED, &[low, high]) => Ok(Event::Completed {
                identifier: u16::from_le_bytes([low, high]),
            }),
            (EVENT_DISCONNECTED, &[low, high]) => Ok(Event::Disconnected {
                error: NonZeroU16::new(u16::from_le_bytes([low, high])),
            }),
            _ => Err(Error::InvalidEvent),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{string::String, vec};

    #[test]
    fn commands_use_the_layouts_of_core() {
        let connect = Connect {
            port: 8883,
            secure: true,
            protocol: Protocol::Version5,
            keep_alive: 30,
            client_identifier: "id",
            user_name: "me",
            password: b"key",
            ..Connect::new("host")
        };
        let mut expected = vec![0x01, 25, 0, 1, 0, 5, 0b11, 30, 0, 0xb3, 0x22, 0, 0];
        for field in ["host", "id", "me", "key"] {
            expected.push(field.len() as u8);
            expected.extend_from_slice(field.as_bytes());
        }
        assert_eq!(Command::Connect(connect).encode().unwrap(), expected);
        assert_eq!(
            Command::Subscribe {
                identifier: 0x0102,
                filter: "a/#",
                maximum_quality: Quality::ExactlyOnce
            }
            .encode()
            .unwrap(),
            b"\x02\x06\x00\x02\x01\x02a/#"
        );
        assert_eq!(
            Command::Unsubscribe {
                identifier: NO_IDENTIFIER,
                filter: "a/#"
            }
            .encode()
            .unwrap(),
            b"\x03\x05\x00\x00\x00a/#"
        );
        assert_eq!(
            Command::Publish {
                identifier: 7,
                topic: "a/b",
                payload: b"xy",
                quality: Quality::AtLeastOnce,
                retain: true
            }
            .encode()
            .unwrap(),
            b"\x04\x0a\x00\x07\x00\x05\x03\x00a/bxy"
        );
        assert_eq!(Command::Disconnect.encode().unwrap(), [0x05, 0, 0]);
    }

    #[test]
    fn a_field_that_does_not_fit_is_refused() {
        let long = String::from_utf8(vec![b'a'; 256]).unwrap();
        assert_eq!(
            Command::Connect(Connect::new(&long)).encode(),
            Err(Error::TooLong)
        );
        assert_eq!(
            Command::Publish {
                identifier: NO_IDENTIFIER,
                topic: "a",
                payload: &vec![0; 65_530],
                quality: Quality::AtMostOnce,
                retain: false
            }
            .encode(),
            Err(Error::TooLong)
        );
    }

    /// Gives `bytes` to the reader, at most `chunk` bytes for each read, and
    /// checks each event.
    fn read(bytes: &[u8], chunk: usize, mut check: impl FnMut(usize, Result<Event<'_>, Error>)) {
        let mut reader = EventReader::default();
        let (mut position, mut events) = (0, 0);
        while position < bytes.len() {
            let buffer = reader.buffer().unwrap();
            let count = buffer.len().min(chunk).min(bytes.len() - position);
            assert_ne!(count, 0);
            buffer[..count].copy_from_slice(&bytes[position..position + count]);
            position += count;
            if reader.advance(count) {
                check(events, reader.event());
                events += 1;
            }
        }
    }

    #[test]
    fn events_are_read_with_reads_of_any_length() {
        let bytes = b"\x81\x01\x00\x01\x82\x08\x00\x05\x03\x00a/bhi\x82\x04\x00\x00\x01\x00t\x84\x02\x00\x02\x01\x83\x02\x00\x00\x00\x83\x02\x00\x07\x00";
        for chunk in 1..=bytes.len() {
            let mut count = 0;
            read(bytes, chunk, |index, event| {
                count += 1;
                let expected = match index {
                    0 => Event::Connected {
                        session_resumed: true,
                    },
                    1 => Event::Message(Message {
                        topic: "a/b",
                        payload: b"hi",
                        quality: Quality::AtLeastOnce,
                        retained: true,
                    }),
                    2 => Event::Message(Message {
                        topic: "t",
                        payload: b"",
                        quality: Quality::AtMostOnce,
                        retained: false,
                    }),
                    3 => Event::Completed { identifier: 0x0102 },
                    4 => Event::Disconnected { error: None },
                    _ => Event::Disconnected {
                        error: NonZeroU16::new(7),
                    },
                };
                assert_eq!(event, Ok(expected), "reads of {chunk} bytes");
            });
            assert_eq!(count, 6);
        }
    }

    #[test]
    fn malformed_events_are_refused() {
        for bytes in [
            // An unknown kind, a body of another length and an empty body.
            &b"\x90\x00\x00"[..],
            b"\x81\x02\x00\x00\x00",
            b"\x83\x00\x00",
            b"\x84\x01\x00\x01",
            // The topic is longer than the body, is not UTF-8, or the quality is 3.
            b"\x82\x04\x00\x00\x02\x00a",
            b"\x82\x04\x00\x00\x01\x00\xff",
            b"\x82\x04\x00\x03\x01\x00a",
        ] {
            let mut count = 0;
            read(bytes, 64, |_, event| {
                count += 1;
                assert_eq!(event, Err(Error::InvalidEvent), "{bytes:?}");
            });
            assert_eq!(count, 1, "{bytes:?}");
        }
        assert_eq!(EventReader::default().event(), Err(Error::InvalidEvent));
    }
}
