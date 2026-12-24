//! The typed control commands of the device nodes.

use file_system::ControlCommand;
use std::{
    fs::{File, OpenOptions},
    io,
    os::fd::AsRawFd,
};

/// The host requires 16-byte-aligned control payloads.
#[repr(align(16))]
struct Aligned<T>(T);

/// Opens a node to configure and use it.
pub fn open(path: &str) -> io::Result<File> {
    OpenOptions::new().read(true).write(true).open(path)
}

pub fn control<C: ControlCommand>(file: &File, _: C, input: C::Input) -> io::Result<C::Output>
where
    C::Output: Default,
{
    let input = Aligned(input);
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
