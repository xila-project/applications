//! HTTP requests and status handling for Home Assistant.

use crate::error::{Error, Result};
pub use guest_interface::endpoint::Endpoint;
use std::{format, vec::Vec};
use zeroize::Zeroizing;

#[cfg(target_arch = "wasm32")]
pub use wasm_response::http::device;
pub use wasm_response::http::read_body;
pub use wasm_response::http::{Body, Connector, Transport, read_response};

const USER_AGENT: &str = "Xila-Home-Assistant";
pub const JSON: &str = "application/json";

/// The request bytes for `path`, below the base path: a `POST` when there
/// is a `body`, else a `GET`. The `token` is empty in a sign-in step.
fn request(
    endpoint: &Endpoint,
    path: &str,
    token: &str,
    content_type: &str,
    body: Option<&str>,
) -> Vec<u8> {
    let mut request = format!(
        "{} {}{path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nAccept: {JSON}\r\nAccept-Encoding: identity\r\nUser-Agent: {USER_AGENT}\r\n",
        if body.is_some() { "POST" } else { "GET" },
        endpoint.base_path,
        endpoint.host
    );
    if !token.is_empty() {
        request.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    if let Some(body) = body {
        request.push_str(&format!(
            "Content-Type: {content_type}\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    request.push_str("\r\n");
    // The body is last: it can hold a password, and must not move after.
    request.push_str(body.unwrap_or_default());
    request.into_bytes()
}

/// Sends one request, then reads the head of its answer. See
/// [`request`] for the arguments.
pub fn send<C: Connector>(
    connector: &mut C,
    endpoint: &Endpoint,
    path: &str,
    token: &str,
    content_type: &str,
    body: Option<&str>,
) -> Result<(u16, Body<C::Transport>)> {
    let request = Zeroizing::new(request(endpoint, path, token, content_type, body));
    let transport = connector.send(endpoint.device(), &request)?;
    drop(request);
    Ok(read_response(transport)?)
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
            request(&endpoint, "/api/states/light.living_room", "secret", JSON, None),
            b"GET /api/states/light.living_room HTTP/1.1\r\nHost: homeassistant.local:8123\r\nConnection: close\r\nAccept: application/json\r\nAccept-Encoding: identity\r\nUser-Agent: Xila-Home-Assistant\r\nAuthorization: Bearer secret\r\n\r\n"
        );
        let endpoint = Endpoint::parse("https://homeassistant.example.com:8123/hass/").unwrap();
        assert_eq!(endpoint.device(), "/devices/network/https_client");
        let request = request(
            &endpoint,
            "/api/services/light/toggle",
            "t",
            JSON,
            Some("{}"),
        );
        let text = core::str::from_utf8(&request).unwrap();
        assert!(
            text.starts_with("POST /hass/api/services/light/toggle HTTP/1.1\r\nHost: homeassistant.example.com:8123\r\n")
        );
        assert!(text.ends_with("Content-Type: application/json\r\nContent-Length: 2\r\n\r\n{}"));
        assert_eq!(Endpoint::parse("homeassistant.local:8123"), None);
    }

    #[test]
    fn status_errors() {
        assert_eq!(status_error(403), Error::Forbidden);
        assert_eq!(status_error(502), Error::Http(502));
    }
}
