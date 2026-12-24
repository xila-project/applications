//! Connects digital inputs, outputs and temperature sensors to Home Assistant.
//! Usage: `sensor_node [CONFIGURATION]`. Without an argument, the file is
//! `configuration.json` in the configuration directory of the application.

#[cfg(target_arch = "wasm32")]
mod bus;
#[cfg(target_arch = "wasm32")]
mod control;
#[cfg(target_arch = "wasm32")]
mod line;
#[cfg(target_arch = "wasm32")]
mod service;

#[cfg(target_arch = "wasm32")]
fn main() -> std::process::ExitCode {
    service::run()
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    println!("This program is a WebAssembly guest. Build it for wasm32-wasip1.");
}
