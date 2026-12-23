//! Waits for the devices behind `fd_read`, `fd_write` and `fd_control`.
//!
//! Each of these calls asks the device one time without a wait. When the device
//! answers `WouldBlock` and the descriptor has no `NONBLOCK` flag, the call gives
//! the same operation to the engine as [`Pending::Path`], so a stop of the guest
//! ends the wait as for the path calls. If the engine cannot suspend the guest, as
//! WAMR in the start function, the call returns `EAGAIN`.
//!
//! The operation takes the descriptor out of the table of the process while it
//! waits. The guest is suspended, so it cannot see the gap. The completion puts
//! the descriptor back, also after an error.

use alloc::boxed::Box;
use core::future::Future;
use xila::{
    file_system::{ControlCommandIdentifier, StateFlags},
    io_error::Kind,
    shared::AnyByLayout,
    virtual_file_system::File,
};

use super::{
    Error, Pending, WasiCaller, WasiContext,
    context::{Descriptor, FileVariant, ItemConstructor},
    error::{CombinedError, kind_error},
    path::{Completion, PendingPathCall},
};
use crate::host::translation::{GuestMemory, GuestPointer, GuestSlice, WasiVector, WasmUsize};

/// Largest input or output payload of `fd_control`, and largest transfer of a
/// call that waits. A longer transfer returns a short count.
pub(super) const MAXIMUM_PAYLOAD: usize = 256;

/// A host copy of guest bytes, aligned for the payload of any control command.
#[repr(align(16))]
pub(super) struct Payload(pub [u8; MAXIMUM_PAYLOAD]);

/// The heap holds the bytes, so the operation and its completion pass a
/// pointer and do not copy them.
fn copy_of(bytes: &[u8]) -> Box<Payload> {
    let mut payload = Box::new(Payload([0; MAXIMUM_PAYLOAD]));
    payload.0[..bytes.len()].copy_from_slice(bytes);
    payload
}

/// The operation that waits, with the guest offsets of its outputs.
enum Operation {
    Read {
        output: GuestSlice<u8>,
        moved: GuestPointer<WasmUsize>,
    },
    Write {
        length: usize,
        moved: GuestPointer<WasmUsize>,
    },
    Control {
        command: ControlCommandIdentifier,
        input: Box<Payload>,
        input_length: usize,
        output: GuestSlice<u8>,
    },
}

/// Read into, or write from, the first vector that is not empty. The result is
/// the error of the call, or the interrupt that suspends the guest.
pub(super) fn transfer(
    caller: &mut impl WasiCaller,
    descriptor: u32,
    vectors: &[WasiVector],
    moved: WasmUsize,
    write: bool,
) -> Result<(), CombinedError> {
    check_wait(caller, descriptor)?;
    let vector = vectors
        .iter()
        .find(|vector| vector.length != 0)
        .ok_or(Error::Again)?;
    let length = vector.length.min(MAXIMUM_PAYLOAD as WasmUsize);
    let guest = GuestSlice::<u8>::new(vector.buffer, length);
    let moved = GuestPointer::new(moved);
    let length = length as usize;
    let (operation, buffer) = if write {
        let memory = caller.memory()?;
        let bytes = memory.bytes(guest).ok_or(Error::Fault)?;
        (Operation::Write { length, moved }, copy_of(bytes))
    } else {
        let output = guest;
        (Operation::Read { output, moved }, copy_of(&[]))
    };
    wait(caller, descriptor, operation, buffer)
}

/// Send `command` with `input`.
pub(super) fn control(
    caller: &mut impl WasiCaller,
    descriptor: u32,
    command: ControlCommandIdentifier,
    input: &[u8],
    output: GuestSlice<u8>,
) -> Result<(), CombinedError> {
    check_wait(caller, descriptor)?;
    let operation = Operation::Control {
        command,
        input: copy_of(input),
        input_length: input.len(),
        output,
    };
    let answer = copy_of(&[]);
    wait(caller, descriptor, operation, answer)
}

/// Return `EAGAIN` if the call must not wait.
fn check_wait(caller: &mut impl WasiCaller, number: u32) -> Result<(), CombinedError> {
    let can_suspend = caller.can_suspend();
    let wasi = caller.wasi();
    let file = wasi.get_synchronous_file(number).ok_or(Error::Badf)?;
    let state = file.get_state().map_err(kind_error)?;
    if !can_suspend || state.contains(StateFlags::NonBlocking) {
        return Err(Error::Again.into());
    }
    Ok(())
}

fn wait(
    caller: &mut impl WasiCaller,
    number: u32,
    operation: Operation,
    buffer: Box<Payload>,
) -> Result<(), CombinedError> {
    let descriptor = caller.wasi().files.remove(&number).ok_or(Error::Badf)?;
    let Descriptor { item, rights } = descriptor;
    let (FileVariant { file }, variant) = item.into_file().ok_or(Error::Isdir)?;
    let file = File::from_synchronous_file(file);
    let future = Box::pin(run(number, file, variant, rights, operation, buffer));
    Err(caller
        .suspend(Pending::Path(PendingPathCall(future)))
        .into())
}

/// Run `operation`, then return what completes the call.
#[expect(
    clippy::manual_async_fn,
    reason = "an `async fn` stores each argument two times in its future"
)]
fn run(
    number: u32,
    mut file: File<'static>,
    variant: ItemConstructor,
    rights: (u32, u32),
    mut operation: Operation,
    mut buffer: Box<Payload>,
) -> impl Future<Output = Result<Completion, Error>> {
    async move {
        let result = match &mut operation {
            Operation::Read { output, .. } => {
                let length = output.len() as usize;
                file.read(&mut buffer.0[..length]).await
            }
            Operation::Write { length, .. } => file.write(&buffer.0[..*length]).await,
            Operation::Control {
                command,
                input,
                input_length,
                output,
            } => {
                let length = output.len() as usize;
                let input = input.0.get_mut(..*input_length);
                let answer = buffer.0.get_mut(..length);
                if let (Some(input), Some(answer)) = (input, answer) {
                    // SAFETY: each pointer and length come from one slice, and
                    // the two slices are in different boxes that outlive the
                    // wait. A slice starts at a `Payload`, which is aligned
                    // for the payload of any command.
                    let (input, answer) = unsafe {
                        (
                            AnyByLayout::from_raw_parts(input.as_mut_ptr(), input.len()),
                            AnyByLayout::from_raw_parts(answer.as_mut_ptr(), answer.len()),
                        )
                    };
                    let result = file.control_raw(*command, input, answer).await;
                    result.map(|()| length)
                } else {
                    Err(Kind::InvalidArgument)
                }
            }
        };
        let file = file.into_synchronous_file();
        let item = variant(FileVariant { file });
        let descriptor = Descriptor { item, rights };
        Ok(Completion::Finish(Box::new(
            move |wasi: &mut WasiContext, bytes: &mut [u8]| {
                wasi.files.insert(number, descriptor);
                let count = result.map_err(kind_error)?;
                let mut guest = GuestMemory::new(bytes);
                let (output, moved) = match operation {
                    Operation::Read { output, moved } => (Some(output), Some(moved)),
                    Operation::Write { moved, .. } => (None, Some(moved)),
                    Operation::Control { output, .. } => (Some(output), None),
                };
                if let Some(output) = output {
                    guest.bytes_mut(output).ok_or(Error::Fault)?[..count]
                        .copy_from_slice(&buffer.0[..count]);
                }
                if let Some(moved) = moved {
                    guest.write(moved, count as WasmUsize).ok_or(Error::Fault)?;
                }
                Ok(())
            },
        )))
    }
}
