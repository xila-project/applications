//! The common part of the WebAssembly applications with a screen: small widgets,
//! the files in the configuration directory and the address of a server.
//!
//! Each application contains its own copy of the functions that it uses. The
//! firmware does not contain this library.

pub mod endpoint;
pub mod storage;
#[cfg(target_arch = "wasm32")]
pub mod widgets;
