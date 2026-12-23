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

/// The token that the user gave on this settings screen.
#[derive(Clone, Copy)]
pub enum Input<'a> {
    /// The text of the token field, empty when the user typed nothing.
    Typed(&'a str),
    /// The token read from a file the user chose.
    Imported(&'a str),
}

/// The token of a request to `endpoint`: the input, or else the saved token.
/// `saved` is `None` when there is none, or when the user deletes it.
///
/// The saved token stays with its server. This also holds for an imported
/// token that equals it, because the user can choose the token file itself,
/// or a copy of it, without knowing the token.
pub fn select<'a>(
    input: Input<'a>,
    saved: Option<Saved<'a>>,
    endpoint: &Endpoint,
) -> Result<&'a str> {
    let moved = |saved: Saved<'_>| saved.endpoint != Some(endpoint);
    let token = match (input, input_text(input), saved) {
        (_, "", None) => return Err(Error::MissingToken),
        (_, "", Some(saved)) if moved(saved) => return Err(Error::TokenForNewServer),
        (_, "", Some(saved)) => saved.token,
        (Input::Imported(_), token, Some(saved)) if token == saved.token && moved(saved) => {
            return Err(Error::TokenForNewServer);
        }
        (_, token, _) => token,
    };
    validate_token(token).map(|()| token)
}

fn input_text(input: Input<'_>) -> &str {
    match input {
        Input::Typed(text) | Input::Imported(text) => text.trim(),
    }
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
        let empty = Input::Typed(" ");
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
            assert_eq!(
                select(Input::Imported("secret"), saved, &endpoint(url)),
                Err(Error::TokenForNewServer),
                "{url}"
            );
            // A token that the user knows can go anywhere.
            assert_eq!(
                select(Input::Typed("secret"), saved, &endpoint(url)),
                Ok("secret")
            );
            assert_eq!(
                select(Input::Imported("other"), saved, &endpoint(url)),
                Ok("other")
            );
        }
    }

    #[test]
    fn a_saved_token_without_a_known_server_is_not_sent() {
        let home = endpoint("http://home.example");
        let saved = Some(Saved {
            token: "secret",
            endpoint: None,
        });
        assert_eq!(
            select(Input::Typed(""), saved, &home),
            Err(Error::TokenForNewServer)
        );
    }

    #[test]
    fn input_replaces_the_saved_token_and_is_checked() {
        let home = endpoint("http://home.example");
        let saved = Some(Saved {
            token: "secret",
            endpoint: Some(&home),
        });
        assert_eq!(select(Input::Typed(" new "), saved, &home), Ok("new"));
        assert_eq!(
            select(Input::Typed("two words"), saved, &home),
            Err(Error::ImportInvalid)
        );
        assert_eq!(
            select(Input::Typed(""), None, &home),
            Err(Error::MissingToken)
        );
    }
}
