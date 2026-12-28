//! HTTP requests and status handling for Grafana.

use crate::error::Error;
pub use guest_interface::endpoint::Endpoint;
use std::{format, vec::Vec};

#[cfg(target_arch = "wasm32")]
pub use wasm_response::http::device;
pub use wasm_response::http::{Body, Connector, Transport, read_response};

const USER_AGENT: &str = "Xila-Dashboard";

/// The request bytes for `path`, below the base path.
pub fn request(
    endpoint: &Endpoint,
    method: &str,
    path: &str,
    token: &str,
    body: Option<&[u8]>,
) -> Vec<u8> {
    let mut head = format!(
        "{method} {}{path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nAccept: application/json\r\nAccept-Encoding: identity\r\nUser-Agent: {USER_AGENT}\r\nAuthorization: Bearer {token}\r\n",
        endpoint.base_path, endpoint.host
    );
    if let Some(body) = body {
        head.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    head.push_str("\r\n");
    let mut request = head.into_bytes();
    if let Some(body) = body {
        request.extend_from_slice(body);
    }
    request
}

/// Errors for statuses no caller handles.
pub fn status_error(status: u16) -> Error {
    match status {
        401 | 403 => Error::Unauthorized,
        404 => Error::NotFound,
        status => Error::Http(status),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use wasm_response::Result as ResponseResult;

    /// Serves a canned response in fragments of `step` bytes.
    pub struct Canned {
        pub bytes: Vec<u8>,
        pub position: usize,
        pub step: usize,
    }

    impl Transport for Canned {
        fn read(&mut self, buffer: &mut [u8]) -> ResponseResult<usize> {
            let count = buffer
                .len()
                .min(self.step)
                .min(self.bytes.len() - self.position);
            buffer[..count].copy_from_slice(&self.bytes[self.position..self.position + count]);
            self.position += count;
            Ok(count)
        }
    }

    pub fn canned(text: &str, step: usize) -> Canned {
        Canned {
            bytes: text.as_bytes().to_vec(),
            position: 0,
            step,
        }
    }

    #[test]
    fn endpoints_keep_scheme_host_and_sub_path() {
        let endpoint = Endpoint::parse("https://grafana.example.com").unwrap();
        assert_eq!(endpoint.device(), "/devices/network/https_client");
        assert_eq!(
            request(&endpoint, "GET", "/api/health", "secret", None),
            b"GET /api/health HTTP/1.1\r\nHost: grafana.example.com\r\nConnection: close\r\nAccept: application/json\r\nAccept-Encoding: identity\r\nUser-Agent: Xila-Dashboard\r\nAuthorization: Bearer secret\r\n\r\n"
        );
        let endpoint = Endpoint::parse("http://192.0.2.1:3000/grafana/").unwrap();
        assert_eq!(endpoint.device(), "/devices/network/http_client");
        let request = request(&endpoint, "POST", "/api/ds/query", "t", Some(b"{}"));
        let text = core::str::from_utf8(&request).unwrap();
        assert!(
            text.starts_with("POST /grafana/api/ds/query HTTP/1.1\r\nHost: 192.0.2.1:3000\r\n")
        );
        assert!(text.ends_with("Content-Type: application/json\r\nContent-Length: 2\r\n\r\n{}"));
        assert_eq!(Endpoint::parse("grafana.example.com"), None);
    }

    #[test]
    fn status_errors() {
        assert_eq!(status_error(403), Error::Unauthorized);
        assert_eq!(status_error(502), Error::Http(502));
    }
}
