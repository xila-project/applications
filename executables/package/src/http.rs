//! Minimal HTTPS requests over the `/devices/network/https_client` device.
//!
//! Firmware mounts this device only when it is built with verified HTTPS: the
//! `transport_layer_security` feature and a trust anchor publisher key. The
//! device then checks the server certificate against the signed trust store.
//! Nothing fetched here is trusted on its own: registry metadata is verified
//! from the repository's root key and archives by their SHA-256.

use alloc::{
    format,
    string::{String, ToString},
    vec,
    vec::Vec,
};
use core::pin::pin;
#[cfg(feature = "fleet-report")]
use core::{future::poll_fn, pin::Pin, task::Poll, time::Duration};
#[cfg(feature = "fleet-report")]
use xila::{executable::ExecutableContext, task::sleep};
use xila::{
    file_system::{AccessFlags, Path},
    task::TaskIdentifier,
    virtual_file_system::{File, VirtualFileSystem},
};

use xila_http::{HttpResponseParser, Url};

const HTTPS_CLIENT: &str = "/devices/network/https_client";
const MAX_REDIRECTS: usize = 5;
/// Largest response head the device publishes (Platforms `RESPONSE_BUFFER_SIZE`);
/// GitHub release redirects need about 5.5 KB.
const HEAD_BUFFER: usize = 8192;
/// Size of each body read; the body reuses the head buffer, which must hold one chunk.
const CHUNK: usize = 2048;
const _: () = assert!(CHUNK <= HEAD_BUFFER);

/// Receives the response body in chunks.
pub trait Sink {
    async fn write(&mut self, bytes: &[u8]) -> Result<(), String>;

    /// The value of the `Authorization` header of the request.
    #[cfg(feature = "fleet")]
    fn authorization(&self) -> Option<&str> {
        None
    }

    /// The document to send. The request is then a `POST`.
    #[cfg(feature = "fleet-report")]
    fn document(&self) -> Option<&Document> {
        None
    }
}

/// A JSON document for [`post`].
#[cfg(feature = "fleet-report")]
pub struct Document {
    text: String,
    /// Has the termination signals, which stop the request.
    context: &'static ExecutableContext,
}

/// Collects a body of at most `limit` bytes.
pub struct Memory {
    pub bytes: Vec<u8>,
    limit: usize,
    /// The value of the `Authorization` header of the request.
    #[cfg(feature = "fleet")]
    authorization: Option<String>,
    #[cfg(feature = "fleet-report")]
    document: Option<Document>,
}

impl Memory {
    pub fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
            #[cfg(feature = "fleet")]
            authorization: None,
            #[cfg(feature = "fleet-report")]
            document: None,
        }
    }
}

impl Sink for Memory {
    async fn write(&mut self, bytes: &[u8]) -> Result<(), String> {
        if self.bytes.len() + bytes.len() > self.limit {
            return Err(format!(concat!(text!(too_large), "{} bytes"), self.limit));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }

    #[cfg(feature = "fleet")]
    fn authorization(&self) -> Option<&str> {
        self.authorization.as_deref()
    }

    #[cfg(feature = "fleet-report")]
    fn document(&self) -> Option<&Document> {
        self.document.as_ref()
    }
}

// The fixed parts of the messages, for a program that must recognize a problem.
pub(crate) const CONNECTION: &str = "connection to ";
pub(crate) const HEAD_TOO_LARGE: &str = "response head too large";
pub(crate) const NO_STATUS: &str = "invalid HTTP status line";
pub(crate) const NO_LOCATION: &str = "redirect without Location";

fn connection_failed(host: &str, problem: impl core::fmt::Display) -> String {
    format!("{CONNECTION}{host} failed: {problem}")
}

/// Whether `problem` is a failed connection, not an answer of the server.
#[cfg(any(feature = "package-updates", feature = "fleet"))]
pub fn is_connection_failure(problem: &str) -> bool {
    problem.starts_with(CONNECTION)
}

/// Whether `problem` is a failed connection to the server of `url`. Another
/// server can hold the archives of a registry.
#[cfg(feature = "fleet")]
pub fn is_connection_failure_to(url: &str, problem: &str) -> bool {
    Url::parse(url).is_some_and(|url| {
        problem
            .strip_prefix(CONNECTION)
            .and_then(|text| text.strip_prefix(url.host))
            .is_some_and(|text| text.starts_with(" failed"))
    })
}

fn request(url: &Url<'_>) -> String {
    format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: xila-package\r\nAccept: */*\r\nConnection: close\r\n\r\n",
        url.path, url.host
    )
}

/// Resolve a `Location` header against the current URL. A URL has no space. A text
/// with a space could select the exit status of the command (see `exit_status`).
fn redirect(current: &Url<'_>, location: &str) -> Result<String, String> {
    if location.contains(' ') {
        Err(concat!(text!(redirect), "to an address with a space").into())
    } else if location.starts_with("https://") {
        Ok(location.to_string())
    } else if location.starts_with('/') && !location.starts_with("//") {
        Ok(format!("https://{}{location}", current.host))
    } else {
        Err(format!(concat!(text!(redirect), "to {}"), location))
    }
}

enum Outcome {
    Done,
    Redirect(String),
}

async fn exchange(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    url: &str,
    sink: &mut impl Sink,
) -> Result<Outcome, String> {
    let parsed = Url::parse(url).ok_or_else(|| format!("invalid URL {url}"))?;
    if parsed.scheme != "https" || parsed.host.is_empty() {
        return Err(format!("only HTTPS URLs are fetched: {url}"));
    }
    let mut device = File::open(
        vfs,
        task,
        Path::from_str(HTTPS_CLIENT),
        AccessFlags::READ_WRITE.into(),
    )
    .await
    .map_err(|e| format!("cannot open {HTTPS_CLIENT}: {e}"))?;
    #[cfg(feature = "fleet-report")]
    let context = sink.document().map(|document| document.context);
    let result = {
        let transfer = pin!(async {
            #[allow(unused_mut)]
            let mut request = request(&parsed);
            #[cfg(feature = "fleet")]
            if let Some(authorization) = sink.authorization() {
                // Before the empty line that ends the head.
                request.truncate(request.len() - 2);
                request.push_str("Authorization: ");
                request.push_str(authorization);
                request.push_str("\r\n\r\n");
            }
            // The device starts the exchange at the first write, so one write must
            // hold the complete request.
            #[cfg(feature = "fleet-report")]
            if let Some(Document { text, .. }) = sink.document() {
                request.replace_range(..3, "POST");
                request.truncate(request.len() - 2);
                request.push_str(&format!(
                    "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{text}",
                    text.len()
                ));
            }
            let mut written = 0;
            while written < request.len() {
                let count = device
                    .write(&request.as_bytes()[written..])
                    .await
                    .map_err(|e| connection_failed(parsed.host, e))?;
                if count == 0 {
                    return Err(connection_failed(parsed.host, "request write stalled"));
                }
                written += count;
            }

            // The head is published on its own; read until its blank line.
            let mut head = vec![0u8; HEAD_BUFFER];
            let mut filled = 0;
            while !head[..filled].windows(4).any(|w| w == b"\r\n\r\n") {
                if filled == head.len() {
                    return Err(HEAD_TOO_LARGE.to_string());
                }
                let count = device
                    .read(&mut head[filled..])
                    .await
                    .map_err(|e| connection_failed(parsed.host, e))?;
                if count == 0 {
                    return Err(connection_failed(
                        parsed.host,
                        "closed before the response head",
                    ));
                }
                filled += count;
            }
            let response = HttpResponseParser::from_buffer(&head[..filled]);
            let status = response
                .get_status_code()
                .ok_or_else(|| NO_STATUS.to_string())?;
            match status {
                #[cfg(feature = "fleet-report")]
                200..=299 if sink.document().is_some() => return Ok(Outcome::Done),
                200 => {}
                301 | 302 | 303 | 307 | 308 => {
                    let location = response
                        .get_headers()
                        .find(|(name, _)| name.eq_ignore_ascii_case("location"))
                        .map(|(_, value)| value.trim())
                        .ok_or_else(|| NO_LOCATION.to_string())?;
                    return Ok(Outcome::Redirect(redirect(&parsed, location)?));
                }
                404 => return Err(format!(concat!(text!(not_found), "{}"), url)),
                other => return Err(format!(concat!(text!(status), "{} for {}"), other, url)),
            }

            // The head has been inspected: its allocation now holds the body chunks.
            let mut chunk = head;
            loop {
                let count = device
                    .read(&mut chunk[..CHUNK])
                    .await
                    .map_err(|e| connection_failed(parsed.host, e))?;
                if count == 0 {
                    return Ok(Outcome::Done);
                }
                sink.write(&chunk[..count]).await?;
            }
        });
        #[cfg(feature = "fleet-report")]
        let transfer = limited(context, task, parsed.host, transfer);
        transfer.await
    };
    let close = device
        .close(vfs)
        .await
        .map_err(|e| format!("cannot close {HTTPS_CLIENT}: {e}"));
    match (result, close) {
        (Err(e), _) => Err(e),
        (Ok(_), Err(e)) => Err(e),
        (Ok(outcome), Ok(())) => Ok(outcome),
    }
}

/// GET `url` into `sink`, following up to five HTTPS redirects.
pub async fn get(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    url: &str,
    sink: &mut impl Sink,
) -> Result<(), String> {
    let mut current = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        match exchange(vfs, task, &current, sink).await? {
            Outcome::Done => return Ok(()),
            Outcome::Redirect(next) => current = next,
        }
    }
    Err(format!("too many redirects for {url}"))
}

/// GET a document of at most `limit` bytes.
pub async fn get_bytes(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    url: &str,
    limit: usize,
) -> Result<Vec<u8>, String> {
    let mut memory = Memory::new(limit);
    get(vfs, task, url, &mut memory).await?;
    Ok(memory.bytes)
}

/// GET a document of at most `limit` bytes, with an optional `Authorization`
/// header. A redirect is refused, because it can send this header to another
/// server.
#[cfg(feature = "fleet")]
pub async fn get_private(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    url: &str,
    authorization: Option<String>,
    limit: usize,
) -> Result<Vec<u8>, String> {
    let mut memory = Memory::new(limit);
    memory.authorization = authorization;
    match exchange(vfs, task, url, &mut memory).await? {
        Outcome::Done => Ok(memory.bytes),
        Outcome::Redirect(_) => Err(refused_redirect(url)),
    }
}

#[cfg(feature = "fleet")]
fn refused_redirect(url: &str) -> String {
    format!(concat!(text!(redirect), "of {}"), url)
}

/// The longest time for a complete report. The device permits 15 seconds for the
/// connection and 15 seconds for each read, so a slow server could answer without
/// an end.
#[cfg(feature = "fleet-report")]
pub const REPORT_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 5 } else { 30 });

/// Stop the transfer of a document at [`REPORT_LIMIT`], and when the task gets a
/// termination signal. Another transfer has no `context` and no limit.
#[cfg(feature = "fleet-report")]
async fn limited(
    context: Option<&'static ExecutableContext>,
    task: TaskIdentifier,
    host: &str,
    mut transfer: Pin<&mut impl Future<Output = Result<Outcome, String>>>,
) -> Result<Outcome, String> {
    let mut end = pin!(sleep(REPORT_LIMIT));
    poll_fn(|poll| {
        if let Poll::Ready(result) = transfer.as_mut().poll(poll) {
            return Poll::Ready(result);
        }
        let Some(context) = context else {
            return Poll::Pending;
        };
        // A signal wakes the task.
        if context.task_manager.termination_requested(task) {
            return Poll::Ready(Err("stopped on request".to_string()));
        }
        end.as_mut()
            .poll(poll)
            .map(|()| Err(connection_failed(host, "no complete answer in time")))
    })
    .await
}

/// Send a JSON document. The body of the answer is ignored. A redirect is
/// refused, as in [`get_private`].
#[cfg(feature = "fleet-report")]
pub async fn post(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    url: &str,
    authorization: Option<String>,
    text: String,
) -> Result<(), String> {
    let mut memory = Memory::new(0);
    memory.authorization = authorization;
    memory.document = Some(Document { text, context });
    match exchange(context.virtual_file_system, task, url, &mut memory).await? {
        Outcome::Done => Ok(()),
        Outcome::Redirect(_) => Err(refused_redirect(url)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_a_closed_get_request() {
        let url = Url::parse("https://registry.xila.dev/root.json").unwrap();
        assert_eq!(
            request(&url),
            "GET /root.json HTTP/1.1\r\nHost: registry.xila.dev\r\nUser-Agent: xila-package\r\nAccept: */*\r\nConnection: close\r\n\r\n"
        );
    }

    #[test]
    fn follows_only_https_redirects() {
        let url = Url::parse("https://github.com/a/b").unwrap();
        assert_eq!(
            redirect(&url, "https://objects.example/x").unwrap(),
            "https://objects.example/x"
        );
        assert_eq!(redirect(&url, "/c").unwrap(), "https://github.com/c");
        assert!(redirect(&url, "http://objects.example/x").is_err());
        assert!(redirect(&url, "//objects.example/x").is_err());
        assert!(redirect(&url, "relative").is_err());
        for location in ["ftp://a b", "https://a/b c", "/b c"] {
            let problem = redirect(&url, location).unwrap_err();
            assert!(!problem.contains(location), "{problem}");
        }
    }
}
