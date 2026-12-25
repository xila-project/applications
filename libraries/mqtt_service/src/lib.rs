//! The common part of the services that publish values over MQTT: the
//! configuration file, the topics, the discovery messages of Home Assistant and
//! the session with the broker.
//!
//! A service is a WebAssembly guest without a screen. It calls
//! [`service::load`], then [`service::run`]. The other modules also build for
//! the host, for the tests.

pub mod broker;
pub mod configuration;
pub mod topic;

#[cfg(target_arch = "wasm32")]
pub mod service;
