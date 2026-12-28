//! The address of a server.

use std::{format, string::String};

/// The base URL of a server, split for requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    secure: bool,
    pub host: String,
    /// Path prefix without a trailing slash, for a server behind a sub-path.
    pub base_path: String,
}

impl Endpoint {
    /// Accepts `http://` and `https://` URLs with a host, no spaces and no
    /// query, fragment or user information.
    pub fn parse(url: &str) -> Option<Self> {
        let (secure, rest) = match url.strip_prefix("https://") {
            Some(rest) => (true, rest),
            None => (false, url.strip_prefix("http://")?),
        };
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        let is_refused = |character: char| {
            character.is_whitespace()
                || character.is_control()
                || matches!(character, '?' | '#' | '@')
        };
        if host.is_empty() || rest.contains(is_refused) {
            return None;
        }
        Some(Self {
            secure,
            host: String::from(host),
            base_path: format!("/{}", path.trim_end_matches('/'))
                .trim_end_matches('/')
                .into(),
        })
    }

    /// The network device that sends the requests.
    pub fn device(&self) -> &'static str {
        if self.secure {
            "/devices/network/https_client"
        } else {
            "/devices/network/http_client"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_keep_scheme_host_and_sub_path() {
        for (url, device, host, base_path) in [
            ("https://example.com", "https_client", "example.com", ""),
            (
                "http://192.0.2.1:3000//",
                "http_client",
                "192.0.2.1:3000",
                "",
            ),
            ("http://a.local/b/c/", "http_client", "a.local", "/b/c"),
        ] {
            let endpoint = Endpoint::parse(url).unwrap();
            assert!(endpoint.device().ends_with(&format!("/{device}")), "{url}");
            assert_eq!((&*endpoint.host, &*endpoint.base_path), (host, base_path));
        }
        for url in [
            "example.com",
            "ftp://example.com",
            "https://",
            "https:///path",
            "https://exa mple.com",
            "https://example.com/\n",
            "https://example.com?a",
            "https://example.com/#a",
            "https://user@example.com",
        ] {
            assert_eq!(Endpoint::parse(url), None, "{url}");
        }
    }
}
