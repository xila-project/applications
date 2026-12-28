//! Failures shown to the user, from the network to the entity states.

use guest_interface::storage;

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
    /// Home Assistant refused the token (401).
    Unauthorized,
    /// Home Assistant refused the request (403).
    Forbidden,
    /// The entity does not exist (404).
    NotFound,
    /// 401 on the template endpoint: it needs an administrator account.
    AdminNeeded,
    /// Home Assistant refused the user name or the password.
    WrongPassword,
    /// Home Assistant refused the code of the second factor.
    WrongCode,
    /// The sign-in expired, or the user deleted the refresh token.
    SignInEnded,
    /// The address of the device is banned, or the user may not sign in (403).
    SignInBlocked,
    /// The server has no sign-in with a password (404).
    SignInUnavailable,
    /// The import file does not exist.
    ImportMissing,
    /// The import file exists but could not be read.
    ImportRead,
    /// The import file holds no token.
    ImportEmpty,
    /// The imported token holds characters a header cannot carry.
    ImportInvalid,
    /// The imported token is longer than the limit.
    ImportTooLong,
    /// Any other unexpected HTTP status.
    Http(u16),
    /// The response is not the JSON that was expected.
    InvalidResponse,
    /// A string or a response part is larger than the application keeps.
    TooLarge,
    /// The configuration or token file could not be read or written.
    Storage,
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
