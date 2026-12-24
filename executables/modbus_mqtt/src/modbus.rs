//! One read request and its answer over Modbus TCP. No function of this
//! program writes to a device.

use crate::register::{Group, Kind};
use rmodbus::{ErrorKind, ModbusProto, client::ModbusRequest, guess_response_frame_len};
use std::{
    fmt,
    io::{self, Read, Write},
    time::Duration,
    vec::Vec,
};

/// The time limit of a connection to a device, and of one answer.
pub const DEVICE_LIMIT: Duration = Duration::from_secs(3);

/// The bytes before the data: the header, the unit, the function and the count.
const DATA_START: usize = 9;
/// The bytes that give the length of the frame.
const HEADER_LENGTH: usize = 6;
pub type Buffer = [u8; u8::MAX as usize];

#[derive(Debug)]
pub enum Error {
    /// The connection did not open.
    Connect(io::Error),
    /// The connection failed, ended or took too long.
    Connection(io::Error),
    /// The answer does not match the request.
    InvalidAnswer,
    /// The device refused the request with this code.
    Exception(u8),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Connection(error)
    }
}

/// The messages are for the person who installs the service.
impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        use io::ErrorKind::{
            BrokenPipe, ConnectionAborted, ConnectionReset, InvalidInput, TimedOut, UnexpectedEof,
        };
        match self {
            Self::Connect(error) | Self::Connection(error) if error.kind() == TimedOut => {
                let seconds = DEVICE_LIMIT.as_secs();
                write!(formatter, "no answer in {seconds} seconds")
            }
            Self::Connect(error) if error.kind() == InvalidInput => {
                formatter.write_str("cannot connect: check the address")
            }
            Self::Connect(error) => write!(formatter, "cannot connect: {error}"),
            Self::Connection(error) => match error.kind() {
                UnexpectedEof | ConnectionReset | ConnectionAborted | BrokenPipe => {
                    formatter.write_str("the device closed the connection")
                }
                _ => write!(formatter, "the connection failed: {error}"),
            },
            Self::InvalidAnswer => formatter.write_str("the answer is not valid"),
            Self::Exception(code) => {
                let problem = match code {
                    2 => "the device has no such address",
                    10 => "the gateway has no path to the device",
                    11 => "the gateway does not reach the device",
                    _ => "the device refused the request",
                };
                write!(formatter, "{problem} (exception {code})")
            }
        }
    }
}

/// The data bytes of a valid answer for `group`.
pub fn data<'a>(group: &Group, buffer: &'a Buffer) -> &'a [u8] {
    &buffer[DATA_START..][..group.length()]
}

/// Reads `group` into `buffer`. [`data`] gives the values.
pub fn read(
    connection: &mut (impl Read + Write),
    unit: u8,
    transaction: u16,
    group: &Group,
    buffer: &mut Buffer,
) -> Result<(), Error> {
    let mut request = ModbusRequest::new_tcp_udp(unit, transaction);
    let mut frame = Vec::with_capacity(12);
    let (start, count) = (group.start, group.count);
    match group.kind {
        Kind::Coil => request.generate_get_coils(start, count, &mut frame),
        Kind::Discrete => request.generate_get_discretes(start, count, &mut frame),
        Kind::Input => request.generate_get_inputs(start, count, &mut frame),
        Kind::Holding => request.generate_get_holdings(start, count, &mut frame),
    }
    .map_err(|_| Error::InvalidAnswer)?;
    connection.write_all(&frame)?;

    connection.read_exact(&mut buffer[..HEADER_LENGTH])?;
    let length = guess_response_frame_len(&buffer[..HEADER_LENGTH], ModbusProto::TcpUdp)
        .map_err(|_| Error::InvalidAnswer)?;
    let answer = &mut buffer[..usize::from(length)];
    connection.read_exact(
        answer
            .get_mut(HEADER_LENGTH..)
            .ok_or(Error::InvalidAnswer)?,
    )?;
    let answer = &*answer;
    match request.parse_slice(answer) {
        // The crate does not compare the number of bytes with the request.
        Ok(data)
            if data.len() == group.length()
                && usize::from(answer[DATA_START - 1]) == data.len() =>
        {
            Ok(())
        }
        // The crate has the wrong numbers for the two exceptions of a gateway,
        // so it reports the codes 10 and 11 as unknown. Take the code from the
        // frame. The crate checked the header.
        Err(error) if error != ErrorKind::FrameBroken => match *answer {
            [.., function, code] if length == 9 && function == request.func as u8 | 0x80 => {
                Err(Error::Exception(code))
            }
            _ => Err(Error::InvalidAnswer),
        },
        _ => Err(Error::InvalidAnswer),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::register::{Type, tests::register};

    /// A connection that gives a fixed answer.
    struct Script<'a> {
        sent: Vec<u8>,
        answer: &'a [u8],
    }

    impl Read for Script<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            // A network gives the bytes in small parts.
            let part = buffer.len().min(3);
            self.answer.read(&mut buffer[..part])
        }
    }

    impl Write for Script<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.sent.write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn exchange(kind: Kind, answer: &[u8]) -> (Vec<u8>, Result<Vec<u8>, Error>) {
        let value_type = if kind.is_bit() { Type::Bit } else { Type::U16 };
        let mut group = Group::new(&register(kind, 0x102, value_type));
        assert!(group.add(&register(kind, 0x103, value_type)));
        let sent = Vec::new();
        let mut script = Script { sent, answer };
        let mut buffer = [0; _];
        let result = read(&mut script, 17, 0x0a0b, &group, &mut buffer);
        let result = result.map(|()| data(&group, &buffer).to_vec());
        (script.sent, result)
    }

    #[test]
    fn each_kind_uses_its_read_function() {
        for (kind, function) in [
            (Kind::Coil, 1),
            (Kind::Discrete, 2),
            (Kind::Holding, 3),
            (Kind::Input, 4),
        ] {
            let data: &[u8] = if kind.is_bit() { &[3] } else { &[1, 2, 3, 4] };
            let count = data.len() as u8;
            let mut answer = vec![0x0a, 0x0b, 0, 0, 0, count + 3, 17, function, count];
            answer.extend_from_slice(data);
            let (sent, result) = exchange(kind, &answer);
            assert_eq!(sent, [0x0a, 0x0b, 0, 0, 0, 6, 17, function, 1, 2, 0, 2]);
            assert_eq!(result.unwrap(), data);
        }
    }

    #[test]
    fn a_wrong_answer_gives_no_data() {
        let valid = [0x0a, 0x0b, 0, 0, 0, 7, 17, 3, 4, 1, 2, 3, 4];
        assert!(exchange(Kind::Holding, &valid).1.is_ok());
        for end in 0..valid.len() {
            let Err(Error::Connection(error)) = exchange(Kind::Holding, &valid[..end]).1 else {
                panic!("{end} bytes are not an answer");
            };
            assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        }
        for (position, value) in [
            (0, 1),  // The transaction.
            (2, 1),  // The protocol.
            (4, 1),  // Too long.
            (5, 0),  // No unit and no function.
            (5, 5),  // Fewer bytes than the request asked for.
            (6, 18), // The unit.
            (7, 4),  // The function.
            (8, 2),  // The number of bytes.
            (8, 0xff),
        ] {
            let mut answer = valid;
            answer[position] = value;
            let result = exchange(Kind::Holding, &answer).1;
            assert!(matches!(result, Err(Error::InvalidAnswer)), "{position}");
        }
    }

    #[test]
    fn an_exception_keeps_its_code() {
        for code in [2, 10, 11, 99] {
            let answer = [0x0a, 0x0b, 0, 0, 0, 3, 17, 0x83, code];
            let result = exchange(Kind::Holding, &answer).1;
            assert!(matches!(result, Err(Error::Exception(value)) if value == code));
        }
        for other in [
            [0x0a, 0x0c, 0, 0, 0, 3, 17, 0x83, 2], // The transaction.
            [0x0a, 0x0b, 0, 0, 0, 3, 17, 0x84, 2], // The function.
        ] {
            let result = exchange(Kind::Holding, &other).1;
            assert!(matches!(result, Err(Error::InvalidAnswer)));
        }
    }

    #[test]
    fn each_message_says_what_to_check() {
        let closed = || io::Error::from(io::ErrorKind::UnexpectedEof);
        let silent = || io::Error::from(io::ErrorKind::TimedOut);
        let wrong = io::Error::from(io::ErrorKind::InvalidInput);
        for (error, message) in [
            (Error::Connect(silent()), "no answer in 3 seconds"),
            (Error::Connect(wrong), "cannot connect: check the address"),
            (Error::Connection(silent()), "no answer in 3 seconds"),
            (
                Error::Connection(closed()),
                "the device closed the connection",
            ),
            (
                Error::Exception(1),
                "the device refused the request (exception 1)",
            ),
            (
                Error::Exception(2),
                "the device has no such address (exception 2)",
            ),
            (
                Error::Exception(11),
                "the gateway does not reach the device (exception 11)",
            ),
        ] {
            assert_eq!(error.to_string(), message);
        }
    }
}
