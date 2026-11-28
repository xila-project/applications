//! Shared storage and graphics operations for WebAssembly applications.

pub mod storage;

#[cfg(target_arch = "wasm32")]
pub mod widgets;
