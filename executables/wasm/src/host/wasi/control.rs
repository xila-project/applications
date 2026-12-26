//! The Xila descriptor control import, `xila_v1.fd_control`.

use device::{audio, gpio, human_interface, neural_network, one_wire, tcp_client};
use xila::file_system::{ControlCommand, ControlCommandIdentifier, ControlDirectionFlags};
use xila::shared::AnyByLayout;

use crate::{
    define_wasi_module,
    host::{
        translation::{GuestSlice, WasmUsize},
        wasi::{
            Error,
            device_wait::{self, MAXIMUM_PAYLOAD, Payload},
            error::{kind_error, wrap_function},
            rights::right,
        },
    },
};

/// The commands that a guest can send. The host refuses all others with
/// `ENOTSUP`, so a new command of the system is not open to guests by default.
/// Record 0091 gives the reason of each entry.
const GUEST_COMMANDS: &[ControlCommandIdentifier] = &[
    audio::GET_CONFIGURATION::IDENTIFIER,
    audio::GET_WRITABLE::IDENTIFIER,
    audio::GET_VOLUME::IDENTIFIER,
    audio::SET_VOLUME::IDENTIFIER,
    audio::START::IDENTIFIER,
    audio::STOP::IDENTIFIER,
    gpio::GET_CAPABILITIES::IDENTIFIER,
    gpio::CONFIGURE::IDENTIFIER,
    gpio::RELEASE::IDENTIFIER,
    human_interface::GET_STATUS::IDENTIFIER,
    neural_network::LOAD::IDENTIFIER,
    neural_network::GET_INPUT_COUNT::IDENTIFIER,
    neural_network::GET_INPUT_INFO::IDENTIFIER,
    neural_network::SET_INPUT_INDEX::IDENTIFIER,
    neural_network::GET_OUTPUT_COUNT::IDENTIFIER,
    neural_network::GET_OUTPUT_INFO::IDENTIFIER,
    neural_network::SET_OUTPUT_INDEX::IDENTIFIER,
    neural_network::COMPUTE::IDENTIFIER,
    one_wire::SEARCH::IDENTIFIER,
    one_wire::SELECT_ROM::IDENTIFIER,
    tcp_client::CONNECT::IDENTIFIER,
];

const CONTROL_PAYLOAD_ALIGNMENT: usize = core::mem::align_of::<Payload>();

/// Whether two byte ranges share at least one byte. An empty range contains no
/// byte, so it overlaps nothing, wherever it starts (xila-project/applications#333).
/// `None` if an end does not fit `usize`, so the caller can report `EFAULT`.
fn spans_overlap(
    first_start: usize,
    first_length: usize,
    second_start: usize,
    second_length: usize,
) -> Option<bool> {
    let first_end = first_start.checked_add(first_length)?;
    let second_end = second_start.checked_add(second_length)?;
    Some(
        first_length != 0
            && second_length != 0
            && first_start < second_end
            && second_start < first_end,
    )
}

define_wasi_module! {
    module: "xila_v1";

    fn fd_control(caller, fd: i32, command: u32, input_ptr: WasmUsize, input_len: WasmUsize, output_ptr: WasmUsize, output_len: WasmUsize) -> i32 {
        wrap_function!({
            let descriptor_number = u32::try_from(fd).map_err(|_| Error::Badf)?;
            caller.wasi().file(fd)?;
            let command = ControlCommandIdentifier::from_raw(command);
            if !GUEST_COMMANDS.contains(&command) {
                return Err(Error::Notsup.into());
            }
            let direction = command.get_direction();
            let needed = match direction {
                ControlDirectionFlags::Read => right::FD_READ,
                ControlDirectionFlags::Write => right::FD_WRITE,
                _ => right::FD_READ | right::FD_WRITE,
            };
            caller.wasi().require_rights(fd, needed)?;

            let input_length = usize::try_from(input_len).map_err(|_| Error::Inval)?;
            let output_length = usize::try_from(output_len).map_err(|_| Error::Inval)?;
            if input_length > MAXIMUM_PAYLOAD || output_length > MAXIMUM_PAYLOAD {
                return Err(Error::Inval.into());
            }
            // Empty payloads still require aligned addresses in linear memory.
            let input_start = usize::try_from(input_ptr).map_err(|_| Error::Fault)?;
            let output_start = usize::try_from(output_ptr).map_err(|_| Error::Fault)?;
            if input_start % CONTROL_PAYLOAD_ALIGNMENT != 0
                || output_start % CONTROL_PAYLOAD_ALIGNMENT != 0
            {
                return Err(Error::Inval.into());
            }
            if spans_overlap(input_start, input_length, output_start, output_length).ok_or(Error::Fault)? {
                return Err(Error::Inval.into());
            }

            let input_slice = GuestSlice::<u8>::new(input_ptr, input_len);
            let output_slice = GuestSlice::<u8>::new(output_ptr, output_len);
            let mut input = Payload([0; MAXIMUM_PAYLOAD]);
            let mut output = Payload([0; MAXIMUM_PAYLOAD]);
            {
                let guest = caller.memory()?;
                let guest_input = guest.bytes(input_slice).ok_or(Error::Fault)?;
                input.0[..input_length].copy_from_slice(guest_input);
                guest.validate_slice(output_slice).ok_or(Error::Fault)?;
            }

            // Both scratch buffers have 16-byte alignment. Their lengths are
            // bounded above, and they remain alive throughout the VFS call.
            let input_layout = unsafe {
                AnyByLayout::from_raw_parts(input.0.as_mut_ptr(), input_length)
            };
            let output_layout = unsafe {
                AnyByLayout::from_raw_parts(output.0.as_mut_ptr(), output_length)
            };
            match caller.wasi().get_synchronous_file(descriptor_number)
                .ok_or(Error::Badf)?
                .control_raw(command, input_layout, output_layout)
                .map_err(kind_error)
            {
                Err(Error::Again) => return device_wait::control(
                    caller, descriptor_number, command, &input.0[..input_length], output_slice,
                ),
                result => result?,
            }

            caller.memory()?
                .bytes_mut(output_slice)
                .ok_or(Error::Fault)?
                .copy_from_slice(&output.0[..output_length]);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::spans_overlap;

    #[test]
    fn empty_payloads_overlap_nothing() {
        // xila-project/applications#333.
        assert_eq!(spans_overlap(16, 0, 0, 32), Some(false));
        assert_eq!(spans_overlap(0, 32, 16, 0), Some(false));
        assert_eq!(spans_overlap(16, 0, 16, 0), Some(false));
        assert_eq!(spans_overlap(0, 32, 16, 4), Some(true));
        assert_eq!(spans_overlap(0, 16, 16, 16), Some(false));
        assert_eq!(spans_overlap(usize::MAX, 2, 0, 1), None);
    }
}
