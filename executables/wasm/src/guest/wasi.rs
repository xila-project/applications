//! Descriptor control commands, which WASI and `std` do not provide.

/// Runs a file-system-specific control command on an open descriptor. The host
/// accepts only the commands of its list and returns `ENOTSUP` for all others.
///
/// `input` and `output` must point to guest memory, use 16-byte-aligned
/// storage, and not overlap. The host validates both spans and limits payloads
/// to 256 bytes.
///
/// # Safety
///
/// `input` must be valid to read for `input_length` bytes and `output` must be
/// valid to write for `output_length` bytes. Both pointers must refer to guest
/// memory, be 16-byte aligned, and their spans must not overlap.
#[allow(clippy::too_many_arguments)]
pub unsafe fn fd_control(
    fd: i32,
    command: u32,
    input: *const u8,
    input_length: u32,
    output: *mut u8,
    output_length: u32,
) -> i32 {
    #[link(wasm_import_module = "xila_v1")]
    unsafe extern "C" {
        fn fd_control(
            fd: i32,
            command: u32,
            input: *const u8,
            input_length: u32,
            output: *mut u8,
            output_length: u32,
        ) -> i32;
    }

    unsafe { fd_control(fd, command, input, input_length, output, output_length) }
}
