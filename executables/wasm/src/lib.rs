//! Xila WebAssembly runtime and guest API (`wasm`).
//!
//! This crate exposes two feature-selected surfaces:
//!
//! - **Guest API (`guest` / `default_guest` features, target `wasm32-wasip1`)**:
//!   The `#![no_std]` guest interface linked by Xila WebAssembly applications.
//!   It re-exports `fd_control` for custom VFS descriptor control commands
//!   over `wasi_snapshot_preview1` and, when the `graphics` feature is enabled,
//!   the generated LVGL widget, window, style, layout, file-picker, and event
//!   functions backed by the `host.xila_graphics_call_retry` import, along with
//!   `EventCode` and `EVENT_CLOSE_REQUESTED`. The `mqtt` and `tcp`
//!   features add clients of the MQTT and TCP devices.
//! - **Host runtime (`engine_wasmi` and `engine_wamr` features)**:
//!   The WebAssembly runner (`WasmExecutable`), WASI Preview 1 host imports,
//!   guest memory translation, and host-side graphics call dispatch.

#![no_std]

extern crate alloc;

// Only the guest API and the hosts read the task metrics records and status
// codes. The dependency cannot be optional: the build dependency has the same
// name, so a `dep:` feature would enable both.
#[cfg(not(any(
    feature = "guest",
    feature = "engine_wasmi",
    all(feature = "engine_wamr", not(target_arch = "wasm32"))
)))]
use xila_task_metrics as _;

#[cfg(all(
    test,
    any(
        feature = "engine_wasmi",
        all(feature = "engine_wamr", not(target_arch = "wasm32"))
    ),
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
testing_support::instantiate_global_allocator!();

// Core owns the event contract; the build script copies its source here.
/// The frozen graphics event values shared with Core.
#[cfg(feature = "graphics")]
mod graphics_event {
    include!(concat!(env!("OUT_DIR"), "/event_code.rs"));
}

#[cfg(feature = "graphics")]
pub use graphics_event::{EVENT_CLOSE_REQUESTED, EventCode};

#[cfg(any(
    feature = "engine_wasmi",
    all(feature = "engine_wamr", not(target_arch = "wasm32"))
))]
mod host;

#[cfg(any(
    feature = "engine_wasmi",
    all(feature = "engine_wamr", not(target_arch = "wasm32"))
))]
pub use host::*;

#[cfg(feature = "guest")]
mod guest;

#[cfg(feature = "guest")]
pub use guest::*;

// The retry ABI uses a negative status outside the Core graphics error range.
#[cfg(all(
    feature = "graphics",
    any(
        feature = "guest",
        all(feature = "engine_wamr", not(target_arch = "wasm32"))
    )
))]
const GRAPHICS_RETRY: i32 = -1;
