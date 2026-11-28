//! HTTP requests and status handling for Home Assistant.

use crate::error::{Error, Result};
use std::{format, string::String, vec::Vec};

#[cfg(target_arch = "wasm32")]
pub use wasm_response::http::device;
pub use wasm_response::http::read_body;
pub use wasm_response::http::{Body, Connector, MAXIMUM_BODY_LENGTH, Transport, read_response};

const USER_AGENT: &str = "Xila-Home-Assistant";

/// Home Assistant's base URL, split for requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    secure: bool,
    host: String,
    /// Path prefix without a trailing slash, for a sub-path install.
    base_path: String,
}

impl Endpoint {
    pub fn parse(url: &str) -> Result<Self> {
        crate::configuration::validate_url(url).map_err(|_| Error::Configuration)?;
        let (secure, rest) = match url.strip_prefix("https://") {
            Some(rest) => (true, rest),
            None => (
                false,
                url.strip_prefix("http://").ok_or(Error::Configuration)?,
            ),
        };
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        Ok(Self {
            secure,
            host: String::from(host),
            base_path: format!("/{}", path.trim_end_matches('/'))
                .trim_end_matches('/')
                .into(),
        })
    }

    pub fn device(&self) -> &'static str {
        if self.secure {
            "/devices/network/https_client"
        } else {
            "/devices/network/http_client"
        }
    }

    /// The request bytes for `path`, below the base path, with the bearer
    /// `token` and an optional JSON `body`.
    pub fn request(&self, method: &str, path: &str, token: &str, body: Option<&[u8]>) -> Vec<u8> {
        let mut head = format!(
            "{method} {}{path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nAccept: application/json\r\nAccept-Encoding: identity\r\nUser-Agent: {USER_AGENT}\r\nAuthorization: Bearer {token}\r\n",
            self.base_path, self.host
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
}

/// Errors for statuses no caller handles.
pub fn status_error(status: u16) -> Error {
    match status {
        401 => Error::Unauthorized,
        403 => Error::Forbidden,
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
        let endpoint = Endpoint::parse("http://homeassistant.local:8123").unwrap();
        assert_eq!(endpoint.device(), "/devices/network/http_client");
        assert_eq!(
            endpoint.request("GET", "/api/states/light.living_room", "secret", None),
            b"GET /api/states/light.living_room HTTP/1.1\r\nHost: homeassistant.local:8123\r\nConnection: close\r\nAccept: application/json\r\nAccept-Encoding: identity\r\nUser-Agent: Xila-Home-Assistant\r\nAuthorization: Bearer secret\r\n\r\n"
        );
        let endpoint = Endpoint::parse("https://homeassistant.example.com:8123/hass/").unwrap();
        assert_eq!(endpoint.device(), "/devices/network/https_client");
        let request = endpoint.request("POST", "/api/services/light/toggle", "t", Some(b"{}"));
        let text = core::str::from_utf8(&request).unwrap();
        assert!(
            text.starts_with("POST /hass/api/services/light/toggle HTTP/1.1\r\nHost: homeassistant.example.com:8123\r\n")
        );
        assert!(text.ends_with("Content-Type: application/json\r\nContent-Length: 2\r\n\r\n{}"));
        assert_eq!(
            Endpoint::parse("homeassistant.local:8123"),
            Err(Error::Configuration)
        );
    }

    #[test]
    fn status_errors() {
        assert_eq!(status_error(403), Error::Forbidden);
        assert_eq!(status_error(502), Error::Http(502));
    }
}
