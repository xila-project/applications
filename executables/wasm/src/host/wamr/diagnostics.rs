//! WAMR diagnostics behind the `wamr_diagnostics` Cargo feature.
//!
//! The feature selects the SDK options that record the guest call stack on a
//! trap (`dump-call-stack`, with function names from the guest's `name` section
//! through `name-section`), enable the WAMR log messages (`log`) and send all
//! WAMR output to the host function `wamr_sdk_vprintf` (`host-output`). This
//! module defines that function and sends the output to the Xila logger. When a
//! guest traps, WAMR dumps its call stack itself, so the host only reports the
//! trap.
//!
//! WAMR gives the function a C format string and a variable argument list. The
//! function formats them into a fixed buffer, without heap use, because it
//! runs inside WAMR, where an allocation failure must not abort. It supports
//! these conversions: `%d`, `%i`, `%u`, `%x`, `%X`, `%c`, `%s` and `%p`, with
//! the flags `-` and `0`, a decimal width, a precision for `%s` and the length
//! modifiers `l`, `ll`, `z`, `j` and `t`. At the first unsupported conversion
//! (for example `%f`, `%.*s` or `%*d`), the function stops reading arguments
//! and prints the rest of the format string as it is.

use core::ffi::{CStr, VaList, c_char, c_int, c_long, c_longlong, c_ulong};
use core::fmt::{self, Write};

use xila::log;

/// The most verbose WAMR log level (`BH_LOG_LEVEL_VERBOSE`): every message is
/// emitted.
const VERBOSE_LEVEL: u32 = 4;

/// The size of the buffer for one message. A longer message is truncated.
const MESSAGE_CAPACITY: usize = 256;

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

/// Receives the WAMR log messages and the guest call stack dump, through the
/// SDK's `host-output` feature, and sends them to the Xila logger.
///
/// WAMR calls the function several times for one message, for example once for
/// the text and once for its newline. The function drops the trailing newlines
/// and the empty fragments. It returns the number of bytes that it formatted.
#[unsafe(no_mangle)]
extern "C" fn wamr_sdk_vprintf(format: *const c_char, arguments: VaList) -> c_int {
    let mut message = Buffer::<MESSAGE_CAPACITY>::new();
    // SAFETY: WAMR passes a NUL-terminated format string and the matching
    // arguments.
    unsafe { format_message(&mut message, format, arguments) };
    let length = message.as_str().len();
    let text = message.trimmed();
    if !text.is_empty() {
        log::warning!("wamr: {text}");
    }
    length as c_int
}

/// A text buffer on the stack that truncates at a character boundary when it
/// is full, so that it always holds valid UTF-8.
struct Buffer<const CAPACITY: usize> {
    bytes: [u8; CAPACITY],
    length: usize,
}

impl<const CAPACITY: usize> Buffer<CAPACITY> {
    const fn new() -> Self {
        Self {
            bytes: [0; CAPACITY],
            length: 0,
        }
    }

    fn as_str(&self) -> &str {
        // The buffer only receives whole characters, so this cannot fail.
        core::str::from_utf8(&self.bytes[..self.length]).unwrap_or("")
    }

    /// The text without its trailing newlines.
    fn trimmed(&self) -> &str {
        self.as_str().trim_end_matches(['\n', '\r'])
    }

    fn remaining(&self) -> usize {
        CAPACITY - self.length
    }

    /// Writes `count` copies of `character`, up to the free space.
    fn repeat(&mut self, character: char, count: usize) {
        for _ in 0..count.min(self.remaining()) {
            let _ = self.write_char(character);
        }
    }

    /// Writes bytes that may not be valid UTF-8. An invalid sequence becomes
    /// U+FFFD.
    fn write_lossy(&mut self, bytes: &[u8]) {
        for chunk in bytes.utf8_chunks() {
            let _ = self.write_str(chunk.valid());
            if !chunk.invalid().is_empty() {
                let _ = self.write_char(char::REPLACEMENT_CHARACTER);
            }
        }
    }
}

impl<const CAPACITY: usize> Write for Buffer<CAPACITY> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let mut end = text.len().min(self.remaining());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.bytes[self.length..self.length + end].copy_from_slice(&text.as_bytes()[..end]);
        self.length += end;
        // A truncated message is not an error.
        Ok(())
    }
}

/// The size of an integer argument, set by the C length modifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Length {
    /// No modifier: `int`.
    Integer,
    /// `l`: `long`, 32 bits on the 32-bit targets.
    Long,
    /// `ll`: `long long`, 64 bits.
    LongLong,
    /// `j`: `intmax_t`, 64 bits on every supported target.
    Maximum,
    /// `z`: `size_t` or `ssize_t`.
    Size,
    /// `t`: `ptrdiff_t`.
    Difference,
}

impl Length {
    /// The size in bytes of the integer type that the modifier selects.
    #[cfg(test)]
    fn size(self) -> usize {
        match self {
            Self::Integer => size_of::<c_int>(),
            Self::Long => size_of::<c_long>(),
            Self::LongLong | Self::Maximum => size_of::<u64>(),
            Self::Size => size_of::<usize>(),
            Self::Difference => size_of::<isize>(),
        }
    }
}

/// A parsed C conversion specification.
struct Specification {
    conversion: u8,
    length: Length,
    zero_pad: bool,
    left_align: bool,
    width: usize,
    precision: Option<usize>,
}

/// Parses one conversion specification after its `%`. Returns the
/// specification and the number of bytes that it uses, or `None` when it is
/// malformed or when the function does not support it.
fn parse_specification(rest: &[u8]) -> Option<(Specification, usize)> {
    let mut index = 0;
    let mut specification = Specification {
        conversion: 0,
        length: Length::Integer,
        zero_pad: false,
        left_align: false,
        width: 0,
        precision: None,
    };
    while let Some(flag) = rest.get(index) {
        match flag {
            b'-' => specification.left_align = true,
            b'0' => specification.zero_pad = true,
            b'+' | b' ' | b'#' | b'\'' => return None,
            _ => break,
        }
        index += 1;
    }
    index += parse_number(&rest[index..], &mut specification.width);
    if rest.get(index) == Some(&b'.') {
        index += 1;
        let mut precision = 0;
        index += parse_number(&rest[index..], &mut precision);
        specification.precision = Some(precision);
    }
    let (length, used) = match (rest.get(index), rest.get(index + 1)) {
        (Some(b'l'), Some(b'l')) => (Length::LongLong, 2),
        (Some(b'l'), _) => (Length::Long, 1),
        (Some(b'j'), _) => (Length::Maximum, 1),
        (Some(b'z'), _) => (Length::Size, 1),
        (Some(b't'), _) => (Length::Difference, 1),
        _ => (Length::Integer, 0),
    };
    specification.length = length;
    index += used;
    let conversion = *rest.get(index)?;
    index += 1;
    // A precision only applies to a string. `h`, `L`, `*` and the other
    // conversions are not supported.
    let supported = match conversion {
        b'%' | b'c' | b'p' => specification.precision.is_none(),
        b'd' | b'i' | b'u' | b'x' | b'X' => specification.precision.is_none(),
        b's' => true,
        _ => false,
    };
    if !supported || (conversion == b'%' && specification.length != Length::Integer) {
        return None;
    }
    specification.conversion = conversion;
    Some((specification, index))
}

/// Parses decimal digits into `value`, without overflow. Returns the number of
/// digits.
fn parse_number(rest: &[u8], value: &mut usize) -> usize {
    let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
    for digit in &rest[..digits] {
        *value = value
            .saturating_mul(10)
            .saturating_add(usize::from(*digit - b'0'));
    }
    digits
}

/// Formats a C format string and its arguments into `message`.
///
/// # Safety
///
/// `format` must point to a NUL-terminated string, and the arguments must match
/// its conversions.
unsafe fn format_message<const CAPACITY: usize>(
    message: &mut Buffer<CAPACITY>,
    format: *const c_char,
    mut arguments: VaList,
) {
    // SAFETY: the caller passes a NUL-terminated format string.
    let format = unsafe { CStr::from_ptr(format) }.to_bytes();
    let mut rest = format;
    while let Some(index) = rest.iter().position(|byte| *byte == b'%') {
        message.write_lossy(&rest[..index]);
        let Some((specification, used)) = parse_specification(&rest[index + 1..]) else {
            // The arguments are unknown from here: print the rest as it is.
            message.write_lossy(&rest[index..]);
            return;
        };
        rest = &rest[index + 1 + used..];
        // SAFETY: the caller passes arguments that match the conversions.
        unsafe { write_conversion(message, &specification, &mut arguments) };
    }
    message.write_lossy(rest);
}

/// Writes one converted argument, padded to the specification's width.
///
/// # Safety
///
/// The next argument must have the type that the specification selects.
unsafe fn write_conversion<const CAPACITY: usize>(
    message: &mut Buffer<CAPACITY>,
    specification: &Specification,
    arguments: &mut VaList,
) {
    // The longest number has 20 digits. A pointer adds a prefix.
    let mut digits = Buffer::<24>::new();
    let mut negative = false;
    let mut prefix = "";
    match specification.conversion {
        b'%' => return message.repeat('%', 1),
        b'd' | b'i' => {
            // SAFETY: the argument has the signed type of the length modifier.
            let value = unsafe { read_signed(specification.length, arguments) };
            negative = value < 0;
            let _ = write!(digits, "{}", value.unsigned_abs());
        }
        b'u' | b'x' | b'X' => {
            // SAFETY: the argument has the unsigned type of the length modifier.
            let value = unsafe { read_unsigned(specification.length, arguments) };
            let _ = match specification.conversion {
                b'u' => write!(digits, "{value}"),
                b'x' => write!(digits, "{value:x}"),
                _ => write!(digits, "{value:X}"),
            };
        }
        b'p' => {
            // SAFETY: the argument is a pointer.
            let value = unsafe { arguments.next_arg::<*const core::ffi::c_void>() } as usize;
            prefix = "0x";
            let _ = write!(digits, "{value:x}");
        }
        b'c' => {
            // SAFETY: the argument is an `int` promoted from `char`.
            let value = unsafe { arguments.next_arg::<c_int>() };
            let character = u8::try_from(value)
                .ok()
                .filter(u8::is_ascii)
                .map_or(char::REPLACEMENT_CHARACTER, char::from);
            let _ = digits.write_char(character);
            return write_padded(message, specification, "", digits.as_str(), false);
        }
        _ => {
            // SAFETY: the argument is a string pointer.
            let pointer = unsafe { arguments.next_arg::<*const c_char>() };
            // SAFETY: the pointer is a C string, as the caller guarantees.
            return unsafe { write_string(message, specification, pointer) };
        }
    }
    let sign = if negative { "-" } else { prefix };
    write_padded(
        message,
        specification,
        sign,
        digits.as_str(),
        specification.zero_pad,
    );
}

/// Reads a signed integer argument. The casts are lossless: `long` is 32 or 64
/// bits, and the cast is the identity on the 64-bit targets.
///
/// # Safety
///
/// The next argument must have the type that `length` selects.
#[allow(clippy::unnecessary_cast)]
unsafe fn read_signed(length: Length, arguments: &mut VaList) -> i64 {
    // SAFETY: the caller guarantees the argument type.
    unsafe {
        match length {
            Length::Integer => i64::from(arguments.next_arg::<c_int>()),
            Length::Long => arguments.next_arg::<c_long>() as i64,
            Length::LongLong | Length::Maximum => arguments.next_arg::<c_longlong>(),
            Length::Size | Length::Difference => arguments.next_arg::<isize>() as i64,
        }
    }
}

/// Reads an unsigned integer argument. The casts are lossless, as for
/// [`read_signed`].
///
/// # Safety
///
/// The next argument must have the type that `length` selects.
#[allow(clippy::unnecessary_cast)]
unsafe fn read_unsigned(length: Length, arguments: &mut VaList) -> u64 {
    // SAFETY: the caller guarantees the argument type.
    unsafe {
        match length {
            Length::Integer => u64::from(arguments.next_arg::<u32>()),
            Length::Long => arguments.next_arg::<c_ulong>() as u64,
            Length::LongLong | Length::Maximum => arguments.next_arg::<u64>(),
            Length::Size | Length::Difference => arguments.next_arg::<usize>() as u64,
        }
    }
}

/// Writes a sign and digits, padded to the width. The zero padding goes between
/// the sign and the digits.
fn write_padded<const CAPACITY: usize>(
    message: &mut Buffer<CAPACITY>,
    specification: &Specification,
    sign: &str,
    digits: &str,
    zero_pad: bool,
) {
    let padding = specification
        .width
        .saturating_sub(sign.len().saturating_add(digits.len()));
    if specification.left_align {
        let _ = message.write_str(sign);
        let _ = message.write_str(digits);
        message.repeat(' ', padding);
    } else if zero_pad {
        let _ = message.write_str(sign);
        message.repeat('0', padding);
        let _ = message.write_str(digits);
    } else {
        message.repeat(' ', padding);
        let _ = message.write_str(sign);
        let _ = message.write_str(digits);
    }
}

/// Writes a C string argument. The precision limits the bytes that it reads.
///
/// # Safety
///
/// `pointer` must be null, or point to a NUL-terminated string, or to as many
/// readable bytes as the precision.
unsafe fn write_string<const CAPACITY: usize>(
    message: &mut Buffer<CAPACITY>,
    specification: &Specification,
    pointer: *const c_char,
) {
    let bytes: &[u8] = if pointer.is_null() {
        b"(null)"
    } else {
        let limit = specification.precision.unwrap_or(usize::MAX);
        let mut length = 0;
        // SAFETY: the loop stops at the NUL terminator, or at the precision,
        // which the caller guarantees to be readable.
        while length < limit && unsafe { *pointer.add(length) } != 0 {
            length += 1;
        }
        // SAFETY: the bytes up to `length` were just read.
        unsafe { core::slice::from_raw_parts(pointer.cast::<u8>(), length) }
    };
    let padding = specification.width.saturating_sub(bytes.len());
    if specification.left_align {
        message.write_lossy(bytes);
        message.repeat(' ', padding);
    } else {
        message.repeat(' ', padding);
        message.write_lossy(bytes);
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use alloc::ffi::CString;
    use alloc::string::String;
    use core::ffi::c_void;

    // The helper only hands a variable argument list to `format_message`.
    #[allow(improper_ctypes_definitions)]
    unsafe extern "C" fn collect(format: *const c_char, arguments: ...) -> String {
        let mut message = Buffer::<MESSAGE_CAPACITY>::new();
        unsafe { format_message(&mut message, format, arguments) };
        String::from(message.as_str())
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
                0x1000_usize as *const c_void,
            )
        };
        assert_eq!(
            message,
            "guest calculator trapped: -1 at 0x0000002a, 3 frames, 0x1000\n"
        );
    }

    #[test]
    fn the_length_modifiers_select_the_native_types() {
        // The sizes come from the target: on a 32-bit target, `long`, `size_t`
        // and `ptrdiff_t` are 4 bytes and only `ll` and `j` are 8 bytes.
        assert_eq!(Length::Integer.size(), 4);
        assert_eq!(Length::Long.size(), size_of::<c_long>());
        assert_eq!(Length::Size.size(), size_of::<usize>());
        assert_eq!(Length::Difference.size(), size_of::<isize>());
        assert_eq!(Length::LongLong.size(), 8);
        assert_eq!(Length::Maximum.size(), 8);
        let (specification, _) = parse_specification(b"lu").unwrap();
        assert_eq!(specification.length, Length::Long);
        let (specification, _) = parse_specification(b"llu").unwrap();
        assert_eq!(specification.length, Length::LongLong);
        let (specification, _) = parse_specification(b"zu").unwrap();
        assert_eq!(specification.length, Length::Size);
        let (specification, _) = parse_specification(b"td").unwrap();
        assert_eq!(specification.length, Length::Difference);
        let (specification, _) = parse_specification(b"ju").unwrap();
        assert_eq!(specification.length, Length::Maximum);
    }

    #[test]
    fn reads_long_size_and_difference_arguments_with_their_own_width() {
        // The maxima differ between a 32-bit and a 64-bit target. The expected
        // text comes from the same Rust type, so that the test checks the width
        // that the formatter reads on the target where it runs.
        let format = CString::new("%lu %ld %lx %zu %zd %tu %td").unwrap();
        let message = unsafe {
            collect(
                format.as_ptr(),
                c_ulong::MAX,
                c_long::MIN,
                c_ulong::MAX,
                usize::MAX,
                isize::MIN,
                usize::MAX,
                isize::MIN,
            )
        };
        assert_eq!(
            message,
            std::format!(
                "{} {} {:x} {} {} {} {}",
                c_ulong::MAX,
                c_long::MIN,
                c_ulong::MAX,
                usize::MAX,
                isize::MIN,
                usize::MAX,
                isize::MIN
            )
        );
    }

    #[test]
    fn reads_the_sixty_four_bit_forms_as_sixty_four_bits() {
        let format = CString::new("%llx %jd %llu").unwrap();
        let message = unsafe { collect(format.as_ptr(), u64::MAX, i64::MIN, u64::MAX) };
        assert_eq!(
            message,
            "ffffffffffffffff -9223372036854775808 18446744073709551615"
        );
    }

    #[test]
    fn keeps_a_literal_percent() {
        let format = CString::new("100%% of it").unwrap();
        assert_eq!(unsafe { collect(format.as_ptr()) }, "100% of it");
    }

    #[test]
    fn prints_the_rest_literally_at_an_unsupported_conversion() {
        // The arguments after `%f` have an unknown layout, so none is read.
        for format in [
            "a %f b %d",
            "a %.*s b %d",
            "a %*d b %d",
            "a %q b %d",
            "a %hd b %d",
            "a %# b %d",
        ] {
            let text = CString::new(format).unwrap();
            let message = unsafe { collect(text.as_ptr(), 1.5_f64, 2) };
            let expected = &format[format.find('%').unwrap()..];
            assert_eq!(message, std::format!("a {expected}"), "{format}");
        }
    }

    #[test]
    fn prints_an_incomplete_conversion_literally() {
        let format = CString::new("done 10%").unwrap();
        assert_eq!(unsafe { collect(format.as_ptr()) }, "done 10%");
    }

    #[test]
    fn puts_the_sign_before_the_zero_padding() {
        let format = CString::new("%06d|%-6d|%6d|%06u|%08x").unwrap();
        let message = unsafe { collect(format.as_ptr(), -42, -42, -42, 42_u32, 0xbeef_u32) };
        assert_eq!(message, "-00042|-42   |   -42|000042|0000beef");
    }

    #[test]
    fn honours_the_precision_of_a_string() {
        let format = CString::new("[%.3s][%5.2s][%-5.2s][%.0s][%s]").unwrap();
        let message = unsafe {
            collect(
                format.as_ptr(),
                c"abcdef".as_ptr(),
                c"abcdef".as_ptr(),
                c"abcdef".as_ptr(),
                c"abcdef".as_ptr(),
                core::ptr::null::<c_char>(),
            )
        };
        assert_eq!(message, "[abc][   ab][ab   ][][(null)]");
    }

    #[test]
    fn replaces_invalid_utf8_and_does_not_overflow_a_huge_width() {
        let format = CString::new("%s|%99999999999999999999999d|").unwrap();
        let invalid = CString::new([b'a', 0xff, b'b']).unwrap();
        let message = unsafe { collect(format.as_ptr(), invalid.as_ptr(), 7) };
        assert!(message.starts_with("a\u{fffd}b|"));
        assert_eq!(message.len(), MESSAGE_CAPACITY);
    }

    #[test]
    fn truncates_a_long_message_at_a_character_boundary() {
        let long = CString::new("é".repeat(200)).unwrap();
        let message = unsafe { collect(c"%s".as_ptr(), long.as_ptr()) };
        assert_eq!(message.len(), MESSAGE_CAPACITY);
        assert!(message.chars().all(|character| character == 'é'));
    }

    #[test]
    fn the_sink_drops_empty_fragments_and_trailing_newlines() {
        let mut message = Buffer::<MESSAGE_CAPACITY>::new();
        let _ = message.write_str("text\r\n\n");
        assert_eq!(message.trimmed(), "text");
        let empty = unsafe { collect(c"\n".as_ptr()) };
        assert!(empty.trim_end_matches(['\n', '\r']).is_empty());
    }
}
