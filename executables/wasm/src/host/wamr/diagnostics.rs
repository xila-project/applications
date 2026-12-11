//! WAMR diagnostics behind the `wamr_diagnostics` Cargo feature.
//!
//! The feature selects the SDK options that record the guest call stack on a
//! trap (`dump-call-stack`, with function names from the guest's `name` section
//! through `name-section`) and enable the WAMR log messages. This module
//! receives both through the SDK's `WAMR_BH_VPRINTF` output hook and sends
//! them to the Xila logger. When a guest traps, WAMR dumps its call stack
//! itself, so the host only reports the trap.

use alloc::string::String;
use core::ffi::{CStr, VaList, c_char, c_int};

use xila::log;

/// The most verbose WAMR log level (`BH_LOG_LEVEL_VERBOSE`): every message is
/// emitted.
const VERBOSE_LEVEL: u32 = 4;

unsafe extern "C" {
    fn bh_log_set_verbose_level(level: u32);
}

/// Lets WAMR emit its log messages. Called once per runtime, before any guest
/// runs.
pub fn enable() {
    // SAFETY: the function takes a plain level value and stores it globally.
    unsafe { bh_log_set_verbose_level(VERBOSE_LEVEL) };
}

/// Reports a guest trap in the Xila log. WAMR dumps the guest call stack itself
/// when the SDK's `dump-call-stack` option is on.
pub fn report_trap(error: &wamr_rust_sdk::interpreter::Error) {
    log::error!("wasm guest trapped: {error}");
}

/// Receives the WAMR log messages and the guest call stack dump through the
/// SDK's `WAMR_BH_VPRINTF` build option and sends them to the Xila logger.
#[unsafe(no_mangle)]
extern "C" fn wamr_diagnostics_vprintf(format: *const c_char, arguments: VaList) -> c_int {
    let message = format_message(format, arguments);
    let length = message.len();
    log::warning!("wamr: {message}");
    length as c_int
}

/// A parsed C conversion specification.
struct Specification {
    conversion: u8,
    /// A `l`, `ll`, `z`, `j` or `t` length modifier widens the argument to 64
    /// bits.
    long: bool,
    zero_pad: bool,
    left_align: bool,
    width: usize,
}

/// Formats a C format string with its arguments, for the subset of the C
/// conversions that WAMR uses in its messages and its call stack dump.
fn format_message(format: *const c_char, mut arguments: VaList) -> String {
    // SAFETY: WAMR passes a NUL-terminated format string.
    let format = unsafe { CStr::from_ptr(format) }.to_bytes();
    let mut message = String::new();
    let mut rest = format;
    while let Some(index) = rest.iter().position(|byte| *byte == b'%') {
        message.push_str(core::str::from_utf8(&rest[..index]).unwrap_or(""));
        let (specification, remainder) = parse_specification(&rest[index + 1..]);
        rest = remainder;
        match specification {
            Some(specification) if specification.conversion == b'%' => message.push('%'),
            Some(specification) => {
                push_conversion(&mut message, &specification, &mut arguments);
            }
            None => message.push('%'),
        }
    }
    message.push_str(core::str::from_utf8(rest).unwrap_or(""));
    message
}

/// Parses one conversion specification after its `%`. Returns the specification
/// and the remaining input.
fn parse_specification(rest: &[u8]) -> (Option<Specification>, &[u8]) {
    let mut index = 0;
    let mut specification = Specification {
        conversion: 0,
        long: false,
        zero_pad: false,
        left_align: false,
        width: 0,
    };
    // Flags.
    while let Some(flag) = rest.get(index) {
        match flag {
            b'-' => specification.left_align = true,
            b'0' => specification.zero_pad = true,
            b'+' | b' ' | b'#' => {}
            _ => break,
        }
        index += 1;
    }
    // Width.
    while let Some(digit) = rest.get(index) {
        if !digit.is_ascii_digit() {
            break;
        }
        specification.width = specification.width * 10 + digit.wrapping_sub(b'0') as usize;
        index += 1;
    }
    // Precision.
    if rest.get(index) == Some(&b'.') {
        index += 1;
        while let Some(digit) = rest.get(index) {
            if !digit.is_ascii_digit() {
                break;
            }
            index += 1;
        }
    }
    // Length modifier. `h` and `hh` promote to `int`, so only the 64-bit forms
    // change the argument type.
    loop {
        match rest.get(index) {
            Some(b'l' | b'z' | b'j' | b't' | b'L') => {
                specification.long = true;
                index += 1;
            }
            Some(b'h') => index += 1,
            _ => break,
        }
    }
    match rest.get(index) {
        Some(b'%') => {
            specification.conversion = b'%';
            (Some(specification), &rest[index + 1..])
        }
        Some(conversion) if conversion.is_ascii_alphabetic() => {
            specification.conversion = *conversion;
            (Some(specification), &rest[index + 1..])
        }
        _ => (None, &rest[index..]),
    }
}

/// Writes one converted argument, padded to the specification's width.
fn push_conversion(message: &mut String, specification: &Specification, arguments: &mut VaList) {
    use core::fmt::Write;
    let conversion = specification.conversion;
    let mut text = String::new();
    match conversion {
        // SAFETY: the argument is an `int`, or a 64-bit integer with a
        // widening length modifier.
        b'd' | b'i' => {
            let value = if specification.long {
                unsafe { arguments.next_arg::<i64>() }
            } else {
                (unsafe { arguments.next_arg::<c_int>() }) as i64
            };
            let _ = write!(text, "{value}");
        }
        // SAFETY: the argument is an `unsigned int`, or a 64-bit integer with
        // a widening length modifier.
        b'u' => {
            let value = if specification.long {
                unsafe { arguments.next_arg::<u64>() }
            } else {
                (unsafe { arguments.next_arg::<u32>() }) as u64
            };
            let _ = write!(text, "{value}");
        }
        b'x' => {
            let value = if specification.long {
                unsafe { arguments.next_arg::<u64>() }
            } else {
                (unsafe { arguments.next_arg::<u32>() }) as u64
            };
            let _ = write!(text, "{value:x}");
        }
        b'X' => {
            let value = if specification.long {
                unsafe { arguments.next_arg::<u64>() }
            } else {
                (unsafe { arguments.next_arg::<u32>() }) as u64
            };
            let _ = write!(text, "{value:X}");
        }
        // SAFETY: the argument is an `int` promoted from `char`.
        b'c' => {
            let value = unsafe { arguments.next_arg::<c_int>() };
            text.push(value as u8 as char);
        }
        b's' => {
            // SAFETY: the argument is a NUL-terminated string pointer.
            let pointer = unsafe { arguments.next_arg::<*const c_char>() };
            if pointer.is_null() {
                text.push_str("(null)");
            } else {
                // SAFETY: WAMR passes a valid NUL-terminated string.
                let value = unsafe { CStr::from_ptr(pointer) }.to_bytes();
                text.push_str(core::str::from_utf8(value).unwrap_or(""));
            }
        }
        // SAFETY: the argument is a pointer.
        b'p' => {
            let value = unsafe { arguments.next_arg::<*const core::ffi::c_void>() } as usize;
            let _ = write!(text, "{value:x}");
        }
        _ => {
            let _ = write!(text, "%{}", conversion as char);
        }
    }
    let padding = specification.width.saturating_sub(text.len());
    let numeric = matches!(conversion, b'd' | b'i' | b'u' | b'x' | b'X' | b'c' | b'p');
    if !specification.left_align {
        if specification.zero_pad && numeric {
            for _ in 0..padding {
                message.push('0');
            }
        } else {
            for _ in 0..padding {
                message.push(' ');
            }
        }
    }
    message.push_str(&text);
    if specification.left_align {
        for _ in 0..padding {
            message.push(' ');
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use alloc::ffi::CString;

    // The returned `String` is not FFI-safe; this helper exists only to hand
    // a variable argument list to `format_message` in the tests.
    #[allow(improper_ctypes_definitions)]
    unsafe extern "C" fn collect(format: *const c_char, arguments: ...) -> String {
        unsafe { collect_list(format, arguments) }
    }

    unsafe fn collect_list(format: *const c_char, arguments: VaList) -> String {
        format_message(format, arguments)
    }

    #[test]
    fn formats_the_conversions_of_the_wamr_messages() {
        let format = CString::new("guest %s trapped: %d at 0x%08x, %llu frames, %p\n").unwrap();
        let message = unsafe {
            collect(
                format.as_ptr(),
                c"calculator".as_ptr(),
                -1,
                0x2a_u32,
                3_u64,
                0x1000_usize as *const core::ffi::c_void,
            )
        };
        assert_eq!(
            message,
            "guest calculator trapped: -1 at 0x0000002a, 3 frames, 1000\n"
        );
    }

    #[test]
    fn keeps_a_literal_percent_and_an_unknown_conversion() {
        let format = CString::new("100%% of %q").unwrap();
        let message = unsafe { collect(format.as_ptr()) };
        assert_eq!(message, "100% of %q");
    }
}
