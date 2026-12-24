//! Publishes the registers of Modbus TCP devices over MQTT.
//! Usage: `modbus_mqtt [CONFIGURATION]`. Without an argument, the file is
//! `configuration.json` in the configuration directory of the application.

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
