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
use xila::{
    file_system::{ControlCommandIdentifier, StateFlags},
    shared::AnyByLayout,
    virtual_file_system::File,
};

use super::{
    Error, Pending, WasiCaller, WasiContext,
    context::{Descriptor, FileVariant},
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

/// The operation that waits, with the guest offsets of its outputs.
enum Operation {
    Read {
        buffer: GuestSlice<u8>,
        moved: GuestPointer<WasmUsize>,
    },
    Write {
        length: usize,
        moved: GuestPointer<WasmUsize>,
    },
    Control {
        command: ControlCommandIdentifier,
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
    let vector = vectors
        .iter()
        .find(|vector| vector.length != 0)
        .ok_or(Error::Again)?;
    let length = vector.length.min(MAXIMUM_PAYLOAD as WasmUsize);
    let buffer = GuestSlice::<u8>::new(vector.buffer, length);
    let moved = GuestPointer::new(moved);
    let mut payload = Payload([0; MAXIMUM_PAYLOAD]);
    let operation = if write {
        let length = length as usize;
        let guest = caller.memory()?;
        payload.0[..length].copy_from_slice(guest.bytes(buffer).ok_or(Error::Fault)?);
        Operation::Write { length, moved }
    } else {
        Operation::Read { buffer, moved }
    };
    wait(caller, descriptor, operation, payload)
}

/// Send `command` with the first `input_length` bytes of `input`.
pub(super) fn control(
    caller: &mut impl WasiCaller,
    descriptor: u32,
    command: ControlCommandIdentifier,
    input: Payload,
    input_length: usize,
    output: GuestSlice<u8>,
) -> Result<(), CombinedError> {
    let operation = Operation::Control {
        command,
        input_length,
        output,
    };
    wait(caller, descriptor, operation, input)
}

fn wait(
    caller: &mut impl WasiCaller,
    number: u32,
    operation: Operation,
    payload: Payload,
) -> Result<(), CombinedError> {
    let can_suspend = caller.can_suspend();
    let wasi = caller.wasi();
    let file = wasi.get_synchronous_file(number).ok_or(Error::Badf)?;
    let state = file.get_state().map_err(kind_error)?;
    if !can_suspend || state.contains(StateFlags::NonBlocking) {
        return Err(Error::Again.into());
    }
    let descriptor = wasi.files.remove(&number).ok_or(Error::Badf)?;
    let future = Box::pin(run(number, descriptor, operation, payload));
    Err(caller
        .suspend(Pending::Path(PendingPathCall(future)))
        .into())
}

/// Run `operation`, then return what completes the call.
async fn run(
    number: u32,
    descriptor: Descriptor,
    operation: Operation,
    mut payload: Payload,
) -> Result<Completion, Error> {
    let Descriptor { item, rights } = descriptor;
    let (FileVariant { file }, variant) = item.into_file().ok_or(Error::Isdir)?;
    let mut file = File::from_synchronous_file(file);
    let result = match &operation {
        Operation::Read { buffer, .. } => {
            let length = buffer.len() as usize;
            file.read(&mut payload.0[..length]).await
        }
        Operation::Write { length, .. } => file.write(&payload.0[..*length]).await,
        Operation::Control {
            command,
            input_length,
            output,
        } => {
            let length = output.len() as usize;
            let mut answer = Payload([0; MAXIMUM_PAYLOAD]);
            // Both payloads have 16-byte alignment, and outlive the wait.
            // `fd_control` checked that both lengths fit the payload.
            let result = unsafe {
                let input = AnyByLayout::from_raw_parts(payload.0.as_mut_ptr(), *input_length);
                let output = AnyByLayout::from_raw_parts(answer.0.as_mut_ptr(), length);
                file.control_raw(*command, input, output).await
            };
            payload = answer;
            result.map(|()| length)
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
                Operation::Read { buffer, moved } => (Some(buffer), Some(moved)),
                Operation::Write { moved, .. } => (None, Some(moved)),
                Operation::Control { output, .. } => (Some(output), None),
            };
            if let Some(output) = output {
                guest.bytes_mut(output).ok_or(Error::Fault)?[..count]
                    .copy_from_slice(&payload.0[..count]);
            }
            if let Some(moved) = moved {
                guest.write(moved, count as WasmUsize).ok_or(Error::Fault)?;
            }
            Ok(())
        },
    )))
}
