//! GPIO line nodes `/devices/gpio/<name>`, used only through file operations
//! and the control commands of Core's `device::gpio` contract.
//!
//! Opening a node is exclusive: while a descriptor is open, another `open`
//! fails with `EBUSY`. The system releases a line when its last descriptor
//! closes. The application sends `RELEASE` before it closes a line that it
//! configured, so that it can report a release that fails.

use device::gpio::{
    ABI_VERSION, CONFIGURE, CapabilitiesAbi, ConfigureAbi, GET_CAPABILITIES, RELEASE, VersionAbi,
};
use file_system::ControlCommand;
use hardware_lab::{Capabilities, Drive, Failure, Mode, Pull, compare_names};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::fd::AsRawFd,
};

pub const DIRECTORY: &str = "/devices/gpio";

const VERSION: VersionAbi = VersionAbi {
    version: ABI_VERSION,
    reserved: 0,
};

/// The host requires 16-byte-aligned control payloads.
#[repr(align(16))]
struct Aligned<T>(T);

fn control<C: ControlCommand>(file: &File, _: C, value: C::Input) -> io::Result<C::Output>
where
    C::Output: Default,
{
    let input = Aligned(value);
    let mut output = Aligned(C::Output::default());
    // SAFETY: disjoint live input and output, both aligned to 16 bytes. Each
    // command uses its Core-defined payload layout and identifier.
    let result = unsafe {
        wasm::fd_control(
            file.as_raw_fd(),
            C::IDENTIFIER.raw(),
            core::ptr::from_ref(&input.0).cast(),
            size_of::<C::Input>() as u32,
            core::ptr::from_mut(&mut output.0).cast(),
            size_of::<C::Output>() as u32,
        )
    };
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result));
    }
    Ok(output.0)
}

pub fn failure(error: &io::Error) -> Failure {
    error
        .raw_os_error()
        .map_or(Failure::Other, Failure::from_error_number)
}

/// Names of the line nodes, in board order. A missing directory gives an empty list.
pub fn names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(DIRECTORY)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .collect();
    names.sort_by(|first, second| compare_names(first, second));
    names
}

/// Opens a line to read its capabilities. The descriptor cannot change the line.
pub fn open_readable(name: &str) -> io::Result<File> {
    File::open(format!("{DIRECTORY}/{name}"))
}

/// Opens a line to configure and drive it.
pub fn open(name: &str) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(format!("{DIRECTORY}/{name}"))
}

pub fn capabilities(file: &File) -> io::Result<Capabilities> {
    let reported: CapabilitiesAbi = control(file, GET_CAPABILITIES, VERSION)?;
    Ok(Capabilities {
        input: reported.input != 0,
        output: reported.output != 0,
        pull_up: reported.pull_up != 0,
        pull_down: reported.pull_down != 0,
        open_drain: reported.open_drain != 0,
    })
}

pub fn configure(file: &File, mode: Mode, pull: Pull, drive: Drive) -> io::Result<()> {
    let request = ConfigureAbi {
        version: ABI_VERSION,
        direction: u8::from(mode.is_output()),
        pull: pull as u8,
        drive_mode: if mode.is_output() { drive as u8 } else { 0 },
        initial_level: u8::from(mode == Mode::OutputHigh),
        ..Default::default()
    };
    control(file, CONFIGURE, request).map(drop)
}

pub fn release(file: &File) -> io::Result<()> {
    control(file, RELEASE, VERSION).map(drop)
}

/// The observed level of an input, or the requested level of an output.
pub fn level(mut file: &File) -> io::Result<bool> {
    let mut level = [0];
    file.read_exact(&mut level)?;
    Ok(level[0] != 0)
}

pub fn set_level(mut file: &File, high: bool) -> io::Result<()> {
    file.write_all(&[u8::from(high)])
}
