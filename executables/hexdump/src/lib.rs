#![no_std]
#![cfg(xila_linked_hexdump)]

// Peak stack use of the linked program, measured with Core's
// `linked-stack-high-water-mark` feature and `firmware/debug-log` on the
// ESP32-S3 QEMU board in a release-embedded build: 9,648 bytes for every input
// path tried (all -c widths up to 64, -s and -n, several files, a 64 KiB file,
// -r with one long line and with 2,048 lines, and open errors), and 5,232
// bytes on the usage-error paths. On the x86-64 host the peak is 11,480 bytes
// in a release build and 19,992 in a debug build, so the host stack below
// stays at 64 KiB. The estimate can miss bytes that still match the paint
// pattern, the C library frames can change with the SDK revision, and other
// 32-bit targets were not measured, so keep a 2 KiB margin over the measured
// peak and round up to a whole KiB: 9,648 + 2,048 = 11,696, rounded to 12 KiB.
// Platforms' emulator smoke test fails if a measured peak crosses this size.
#[cfg(target_os = "none")]
const STACK_SIZE: usize = 12 * 1024;
#[cfg(not(target_os = "none"))]
const STACK_SIZE: usize = 64 * 1024;

#[allow(improper_ctypes)]
unsafe extern "C" {
    fn xila_linked_hexdump(startup: *const abi_application::XilaStartup) -> i32;
}

executable::linked_executable!(
    /// Dump or reverse hexadecimal data with the SDK's POSIX example.
    ///
    /// The program receives read access to the user's home directory. It writes no file.
    /// The POSIX layer uses that directory as its root for absolute paths.
    unsafe pub HexdumpExecutable => xila_linked_hexdump,
    exclusive,
    stack_size = STACK_SIZE,
    home = executable::LinkedHome::UserReadOnly,
);
