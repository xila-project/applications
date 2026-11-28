//! Streaming JSON and HTTP response readers for Wasm applications.

pub mod http;
pub mod json;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    InvalidResponse,
    TooLarge,
    Network,
    Timeout,
}

pub type Result<T> = core::result::Result<T, Error>;
