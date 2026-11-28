//! Streaming JSON and HTTP response readers for Wasm applications.

pub mod http;
pub mod json;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The response head or body is malformed.
    InvalidResponse,
    /// The response head or body is longer than its limit.
    TooLarge,
    /// The network device failed.
    Network,
    /// The network device gave no data before the read timeout.
    Timeout,
}

pub type Result<T> = core::result::Result<T, Error>;
