//! The emulation device transport for the WebAssembly guest: writes the
//! message bytes to `/devices/human_interface/emulation` and sends the control
//! command `GET_STATUS`.

use device::human_interface::{ABI_VERSION, EMULATION_PATH, GET_STATUS, StatusAbi, VersionAbi};
use std::{
    fs::{File, OpenOptions},
    io,
    thread::sleep,
    time::Duration,
};

use shortcuts::{Error, Result, channel::Channel};

/// Maps an error of the host to the application error. A busy device and an
/// interrupted call become [`Error::Busy`]: the only bounded retry loop is in
/// [`shortcuts::channel`].
fn map_error(error: io::Error) -> Error {
    match error.kind() {
        io::ErrorKind::NotFound => Error::Missing,
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted => Error::Busy,
        io::ErrorKind::NotConnected => Error::NotConnected,
        _ => Error::Io,
    }
}

/// One opened emulation device.
pub struct Emulation {
    file: File,
}

impl Emulation {
    /// Opens the emulation device node. [`Error::Missing`] when this device
    /// has no such node.
    pub fn open() -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(EMULATION_PATH)
            .map_err(map_error)?;
        Ok(Self { file })
    }
}

impl Channel for Emulation {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        io::Write::write(&mut self.file, bytes).map_err(map_error)
    }

    fn status(&mut self) -> Result<StatusAbi> {
        let version = VersionAbi {
            version: ABI_VERSION,
            reserved: 0,
        };
        wasm::control(&self.file, GET_STATUS, version).map_err(map_error)
    }

    fn pause(&mut self) {
        sleep(Duration::from_millis(1));
    }
}
