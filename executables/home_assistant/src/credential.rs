//! Which token a request from the settings may carry.
//!
//! The settings never show the saved token. They also do not send it to a
//! server other than the one it was saved with, because a person at the screen
//! could enter the address of a server of their own.

use crate::error::{Error, Result};
use crate::net::Endpoint;
use crate::storage::validate_token;

/// The token saved on the device.
#[derive(Clone, Copy)]
pub struct Saved<'a> {
    pub token: &'a str,
    /// The server of the saved configuration, `None` without one.
    pub endpoint: Option<&'a Endpoint>,
}

/// The token of a request to `endpoint`: the typed one, or else the saved one.
/// `typed` is the text of the token field. `saved` is `None` when there is none,
/// or when the user deletes it. The saved token stays with its server.
pub fn select<'a>(
    typed: &'a str,
    saved: Option<Saved<'a>>,
    endpoint: &Endpoint,
) -> Result<&'a str> {
    let token = match (typed.trim(), saved) {
        ("", None) => return Err(Error::MissingToken),
        ("", Some(saved)) if saved.endpoint != Some(endpoint) => {
            return Err(Error::TokenForNewServer);
        }
        ("", Some(saved)) => saved.token,
        (token, _) => token,
    };
    validate_token(token).map(|()| token)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(url: &str) -> Endpoint {
        Endpoint::parse(url).unwrap()
    }

    #[test]
    fn saved_token_stays_with_its_server() {
        let home = endpoint("https://home.example:8123/hass");
        let saved = Some(Saved {
            token: "secret",
            endpoint: Some(&home),
        });
        let empty = " ";
        assert_eq!(select(empty, saved, &home), Ok("secret"));
        // A trailing slash names the same server.
        assert_eq!(
            select(empty, saved, &endpoint("https://home.example:8123/hass/")),
            Ok("secret")
        );
        for url in [
            "http://home.example:8123/hass",
            "https://other.example:8123/hass",
            "https://home.example:8124/hass",
            "https://home.example:8123",
        ] {
            assert_eq!(
                select(empty, saved, &endpoint(url)),
                Err(Error::TokenForNewServer),
                "{url}"
            );
            // A token that the user knows can go anywhere.
            assert_eq!(select("secret", saved, &endpoint(url)), Ok("secret"));
        }
    }

    #[test]
    fn a_saved_token_without_a_known_server_is_not_sent() {
        let home = endpoint("http://home.example");
        let saved = Some(Saved {
            token: "secret",
            endpoint: None,
        });
        assert_eq!(select("", saved, &home), Err(Error::TokenForNewServer));
    }

    #[test]
    fn input_replaces_the_saved_token_and_is_checked() {
        let home = endpoint("http://home.example");
        let saved = Some(Saved {
            token: "secret",
            endpoint: Some(&home),
        });
        assert_eq!(select(" new ", saved, &home), Ok("new"));
        assert_eq!(select("two words", saved, &home), Err(Error::InvalidToken));
        assert_eq!(select("", None, &home), Err(Error::MissingToken));
    }
}
