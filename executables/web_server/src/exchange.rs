//! One request and its answer.

use crate::{
    SITE,
    host::{Connection, Directory, File, Host},
    site,
};
use xila_http::server::{EMPTY_HEADER, RequestHead, parse_request_head};

/// The most bytes of a request head. The same buffer then holds the parts of
/// the answer.
const BUFFER_SIZE: usize = 1024;
/// A browser that loads a page again sends about 10 fields.
const MAXIMUM_FIELDS: usize = 16;
/// `/status` shows the version of Xila only if this entry exists in the home of
/// the service: the version shows an attacker which defects exist.
const SHOW_VERSION: &[u8] = b"show-version";
/// The answer to each request that the service refuses, also a damaged one.
const NOT_FOUND: &[u8] =
    b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";

enum Content<'a> {
    Status,
    File(File<'a>, &'static [u8]),
}

/// Serves one client. A client that leaves early or stays silent is normal, so
/// nothing reports it.
pub(crate) fn serve(host: Host<'_>, home: &Directory<'_>, mut connection: Connection<'_>) {
    let _ = answer(host, home, &mut connection).and_then(|()| connection.finish());
}

/// Returns `None` if the client did not get the complete answer.
fn answer(host: Host<'_>, home: &Directory<'_>, connection: &mut Connection<'_>) -> Option<()> {
    let mut buffer = [0; BUFFER_SIZE];
    let mut length = 0;
    let request = loop {
        // The parser refuses a full buffer without a complete head.
        length += connection.receive(&mut buffer[length..])?;
        let mut fields = [EMPTY_HEADER; MAXIMUM_FIELDS];
        match parse_request_head(&buffer[..length], BUFFER_SIZE, &mut fields) {
            Ok(None) => {}
            Ok(Some(head)) => break select(home, &head),
            Err(_) => break None,
        }
    };
    let Some((has_body, content)) = request else {
        return connection.send(NOT_FOUND);
    };
    match content {
        Content::Status => {
            let mut body = [0; 64];
            let body = write_status(host, home, &mut body)?;
            let head = write_head(&mut buffer, b"application/json", body.len() as u64)?;
            connection.send(head)?;
            if has_body {
                connection.send(body)?;
            }
        }
        Content::File(mut file, media_type) => {
            let mut left = file.size;
            connection.send(write_head(&mut buffer, media_type, left)?)?;
            while has_body && left != 0 {
                // The file can grow or become shorter during the exchange.
                let part = left.min(BUFFER_SIZE as u64) as usize;
                let count = file
                    .read(&mut buffer[..part])
                    .ok()
                    .filter(|count| *count != 0)?;
                connection.send(&buffer[..count])?;
                left -= count as u64;
            }
        }
    }
    Some(())
}

/// Returns the content for a request, and whether the answer includes it.
fn select<'a>(home: &Directory<'a>, head: &RequestHead<'_, '_>) -> Option<(bool, Content<'a>)> {
    let has_body = match head.method {
        "GET" => true,
        "HEAD" => false,
        _ => return None,
    };
    let content = if head.path == "/status" {
        Content::Status
    } else {
        let site = home.open_directory(SITE).ok()?;
        Content::File(site::open(site, head.path)?, site::media_type(head.path))
    };
    Some((has_body, content))
}

/// The response writer of `xila_http` takes the complete body as one slice, so
/// it cannot describe a file that is larger than the memory.
fn write_head<'a>(buffer: &'a mut [u8], media_type: &[u8], size: u64) -> Option<&'a [u8]> {
    let mut text = Text::new(buffer);
    text.push(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: ")?;
    text.push(media_type)?;
    text.push(b"\r\nContent-Length: ")?;
    text.push_number(size)?;
    text.push(b"\r\n\r\n")?;
    Some(text.finish())
}

fn write_status<'a>(
    host: Host<'_>,
    home: &Directory<'_>,
    buffer: &'a mut [u8],
) -> Option<&'a [u8]> {
    let mut text = Text::new(buffer);
    text.push(b"{\"seconds_since_start\":")?;
    text.push_number(host.milliseconds().ok()? / 1000)?;
    if home.has_entry(SHOW_VERSION) {
        let (major, minor) = host.version();
        text.push(b",\"version\":\"")?;
        text.push_number(major.into())?;
        text.push(b".")?;
        text.push_number(minor.into())?;
        text.push(b"\"")?;
    }
    text.push(b"}")?;
    Some(text.finish())
}

/// A text in a buffer. `core::fmt` needs more flash memory.
struct Text<'a> {
    buffer: &'a mut [u8],
    length: usize,
}

impl<'a> Text<'a> {
    fn new(buffer: &'a mut [u8]) -> Self {
        Self { buffer, length: 0 }
    }

    fn push(&mut self, bytes: &[u8]) -> Option<()> {
        let end = self.length + bytes.len();
        self.buffer
            .get_mut(self.length..end)?
            .copy_from_slice(bytes);
        self.length = end;
        Some(())
    }

    fn push_number(&mut self, mut value: u64) -> Option<()> {
        let mut digits = [0; u64::MAX.ilog10() as usize + 1];
        let mut start = digits.len();
        loop {
            start -= 1;
            digits[start] = b'0' + (value % 10) as u8;
            value /= 10;
            if value == 0 {
                return self.push(&digits[start..]);
            }
        }
    }

    fn finish(self) -> &'a [u8] {
        &self.buffer[..self.length]
    }
}
