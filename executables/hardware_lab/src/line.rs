//! GPIO line nodes `/devices/gpio/<name>`, used only through file operations
//! and the control commands of Core's `device::gpio` contract.
//!
//! Opening a node is exclusive: while a descriptor is open, another `open`
//! fails with `EBUSY`. The configuration stays on the line when the descriptor
//! closes, so the application sends `RELEASE` before it closes a line that it
//! configured.

use device::gpio::{ABI_VERSION, CapabilitiesAbi, GET_CAPABILITIES, VersionAbi};
use file_system::ControlCommand;
use hardware_lab::{Capabilities, Failure, compare_names};
use std::{fs::File, io, os::fd::AsRawFd};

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
