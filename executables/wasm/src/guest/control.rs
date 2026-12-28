//! Typed control commands of the device nodes.

extern crate std;

use core::mem::MaybeUninit;
use file_system::ControlCommand;
use std::{
    fs::File,
    io::{self, ErrorKind},
    os::fd::AsRawFd,
    thread::sleep,
    time::Duration,
};

/// The host requires control payloads at a multiple of 16.
#[repr(align(16))]
struct Aligned<T>(T);

/// Sends a command of a `device` contract to the device of `file` and returns
/// its answer.
pub fn control<C: ControlCommand>(file: &File, _: C, input: C::Input) -> io::Result<C::Output> {
    send::<C>(file, input, 0)
}

/// Like [`control`], but tries again for about 8 milliseconds while the device
/// is busy. The audio mixer is busy for a short time when another program uses it.
pub fn control_with_retries<C: ControlCommand>(
    file: &File,
    _: C,
    input: C::Input,
) -> io::Result<C::Output> {
    send::<C>(file, input, 8)
}

fn send<C: ControlCommand>(file: &File, input: C::Input, retries: usize) -> io::Result<C::Output> {
    let input = Aligned(input);
    let mut output = Aligned(MaybeUninit::<C::Output>::zeroed());
    // SAFETY: the pointers and the lengths come from one value of `C::Input` and
    // one of `C::Output`, the types that the command defines. The two values are
    // live, separate and aligned to 16 bytes. `C::Output: PlainData`, so each
    // byte pattern is a valid answer, also zeros.
    unsafe {
        send_bytes(
            file,
            C::IDENTIFIER.raw(),
            (&raw const input.0).cast(),
            size_of::<C::Input>(),
            output.0.as_mut_ptr().cast(),
            size_of::<C::Output>(),
            retries,
        )?;
        Ok(output.0.assume_init())
    }
}

/// The part of [`send`] that does not depend on the command, so that a guest
/// contains it one time.
///
/// # Safety
///
/// The conditions of [`fd_control`](super::fd_control).
unsafe fn send_bytes(
    file: &File,
    command: u32,
    input: *const u8,
    input_length: usize,
    output: *mut u8,
    output_length: usize,
    mut retries: usize,
) -> io::Result<()> {
    loop {
        // SAFETY: the caller gives the conditions.
        let status = unsafe {
            super::fd_control(
                file.as_raw_fd(),
                command,
                input,
                input_length as u32,
                output,
                output_length as u32,
            )
        };
        if status == 0 {
            return Ok(());
        }
        let error = io::Error::from_raw_os_error(status);
        if error.kind() != ErrorKind::WouldBlock || retries == 0 {
            return Err(error);
        }
        retries -= 1;
        sleep(Duration::from_millis(1));
    }
}
