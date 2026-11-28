#![no_std]

embedded_i18n::i18n!("locales");

extern crate alloc;
#[cfg(any(
    target_arch = "wasm32",
    target_os = "linux",
    target_os = "macos",
    target_os = "windows",
))]
extern crate std;

pub mod api;
#[cfg(test)]
mod docs;
pub mod model;
pub mod net;
pub mod state;
pub mod trigger;
pub mod view;
