#![no_std]

embedded_i18n::i18n!("locales");

extern crate alloc;
// `view.rs` calls `f64::round`, which needs `std` in this `no_std` crate. The
// `shared` dependency used to link `std` for it.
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
// The event values come from the guest SDK, which host builds link only for tests.
#[cfg(any(target_arch = "wasm32", test))]
pub mod trigger;
pub mod view;
