//! SSH server of Xila: the connections, the keys and the sessions.

#![no_std]
#![expect(dead_code, reason = "the listener of the server uses these modules")]

extern crate alloc;

mod connection;
mod keys;
mod limits;
mod session;
mod settings;
