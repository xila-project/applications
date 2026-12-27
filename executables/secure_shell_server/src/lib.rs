//! SSH server of Xila: the keys, the sessions and the settings.

#![no_std]
#![expect(dead_code, reason = "the connections of the server use these modules")]

extern crate alloc;

mod keys;
mod session;
mod settings;
