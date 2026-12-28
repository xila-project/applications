//! Failures shown to the user, from the network to the panel queries.

use guest_interface::storage;
use std::string::String;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The configuration is missing or cannot be used.
    Configuration,
    /// No token file, or an empty one.
    MissingToken,
    /// The saved token is for another server than the one in the settings.
    TokenForNewServer,
    /// The network device could not be opened, or the connection failed.
    Network,
    /// The server did not answer in time.
    Timeout,
    /// Grafana refused the token (401 or 403).
    Unauthorized,
    /// The dashboard or the endpoint does not exist (404).
    NotFound,
    /// Any other unexpected HTTP status.
    Http(u16),
    /// The response is not the JSON that was expected.
    InvalidResponse,
    /// A string or a response part is larger than the application keeps.
    TooLarge,
    /// The configuration or token file could not be read or written.
    Storage,
    /// Grafana reported an error for a query; the message is shortened.
    Query(String),
}

pub type Result<T> = core::result::Result<T, Error>;

impl From<wasm_response::Error> for Error {
    fn from(error: wasm_response::Error) -> Self {
        match error {
            wasm_response::Error::InvalidResponse => Self::InvalidResponse,
            wasm_response::Error::TooLarge => Self::TooLarge,
            wasm_response::Error::Network => Self::Network,
            wasm_response::Error::Timeout => Self::Timeout,
        }
    }
}

impl From<storage::Error> for Error {
    fn from(error: storage::Error) -> Self {
        match error {
            storage::Error::TooLarge => Self::TooLarge,
            storage::Error::InvalidToken => Self::MissingToken,
            storage::Error::Storage => Self::Storage,
        }
    }
}
