//! WAMR diagnostics behind the `wamr_diagnostics` Cargo feature.
//!
//! The feature selects the SDK options that record the guest call stack on a
//! trap (`dump-call-stack`, with function names from the guest's `name` section
//! through `name-section`), enable the WAMR log messages (`log`) and send all
//! WAMR output to the host (`host-output`).
//!
//! The SDK formats each WAMR message in C and calls the host function
//! [`wamr_sdk_write`] with a pointer and a length. This module defines that
//! function and sends the text to the Xila logger. No `va_list` crosses the
//! language boundary: on Xtensa, the C compiler and the Rust compiler pass a
//! `va_list` differently (xila-project/applications#469). When a guest traps,
//! WAMR dumps its call stack itself, so the host only reports the trap.

use core::ffi::{c_char, c_uint};
use core::fmt;

use xila::log;

/// The WAMR log level `BH_LOG_LEVEL_WARNING`: WAMR emits errors and warnings.
const WARNING_LEVEL: c_uint = 2;

unsafe extern "C" {
    fn bh_log_set_verbose_level(level: c_uint);
}

/// Lets WAMR emit its warnings and errors. Called once per runtime, before any
/// guest runs.
pub fn enable() {
    // SAFETY: the function takes a plain level value and stores it globally.
    unsafe { bh_log_set_verbose_level(WARNING_LEVEL) };
}

/// Reports a guest trap in the Xila log. WAMR dumps the guest call stack itself
/// when the SDK's `dump-call-stack` option is on.
pub fn report_trap(error: &wamr_rust_sdk::interpreter::Error) {
    log::error!("wasm guest trapped: {error}");
}

/// Receives the WAMR log messages and the guest call stack dump from the SDK
/// and sends them to the Xila logger.
///
/// WAMR emits one message in several fragments, for example the text and then
/// its newline. The function drops the trailing newlines and the empty
/// fragments. It does not use the heap, because it runs inside WAMR, where an
/// allocation failure must not abort.
///
/// # Safety
///
/// `text` must point to `length` readable bytes. The text does not need to be
/// valid UTF-8 or NUL terminated.
#[unsafe(no_mangle)]
unsafe extern "C" fn wamr_sdk_write(text: *const c_char, length: usize) {
    // SAFETY: the caller passes a pointer to `length` readable bytes.
    let bytes = unsafe { core::slice::from_raw_parts(text.cast::<u8>(), length) };
    let bytes = bytes.trim_ascii_end();
    if !bytes.is_empty() {
        log::warning!("wamr: {}", Lossy(bytes));
    }
}

/// Displays bytes as text. An invalid UTF-8 sequence becomes U+FFFD.
struct Lossy<'a>(&'a [u8]);

impl fmt::Display for Lossy<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for chunk in self.0.utf8_chunks() {
            formatter.write_str(chunk.valid())?;
            if !chunk.invalid().is_empty() {
                formatter.write_str("\u{fffd}")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use alloc::format;

    #[test]
    fn a_lossy_text_replaces_invalid_sequences() {
        assert_eq!(
            format!("{}", Lossy(b"#00: 0x002a - inner")),
            "#00: 0x002a - inner"
        );
        assert_eq!(format!("{}", Lossy(b"a\xffb\xc3")), "a\u{fffd}b\u{fffd}");
        assert_eq!(format!("{}", Lossy("été".as_bytes())), "été");
    }

    #[test]
    fn the_write_function_accepts_empty_and_newline_fragments() {
        // The logger is not set up in the tests. The calls must not fail.
        for text in [&b""[..], b"\n", b"\r\n", b"text\n", b"\xff"] {
            // SAFETY: the pointer and the length come from a slice.
            unsafe { wamr_sdk_write(text.as_ptr().cast(), text.len()) };
        }
    }
}
