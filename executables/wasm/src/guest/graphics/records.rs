use alloc::vec::Vec;
use core::ffi::CStr;

use super::{
    ABI_MAJOR, AbiInformation, EVENT_RECORD_VERSION, EventRecord, ObjectHandle, Result,
    STATUS_BUFFER_TOO_SMALL, STATUS_END, abi_information, window_pop_event, window_wait_event,
};

/// Timeout value for [`wait_for_window_event`] that waits without a time limit.
pub const WAIT_WITHOUT_TIME_LIMIT: u32 = u32::MAX;

const STATUS_UNSUPPORTED: i32 = 4;
const STATUS_RESOURCE_LIMIT: i32 = 6;
const STATUS_INVALID_VALUE: i32 = 7;

/// The lowest graphics minor version that the guests of this repository need.
///
/// Minor 1 added `window_wait_event`, which every guest calls when its event queue
/// is empty (record 0033). A host with minor 0 has no such function, so the guest
/// must fail at the version check with status 4 (`Unsupported`) instead of
/// exiting at its first wait. Raise this when a guest starts to call a newer function.
pub const GUEST_MINIMUM_MINOR: u16 = 1;

/// Check the graphics version and features before the first display call.
pub fn require_graphics(minimum_minor: u16, required_features: u64) -> Result<()> {
    let mut information = AbiInformation::default();
    let mut required = 0;
    let size = size_of::<AbiInformation>() as u32;
    unsafe { abi_information((&raw mut information).cast(), size, &mut required)? };
    // A newer host can have a longer structure. The guest reads the part that
    // it knows.
    if required < size
        || information.size < size
        || information.major != ABI_MAJOR
        || information.minor < minimum_minor
        || information.features & required_features != required_features
    {
        return Err(STATUS_UNSUPPORTED);
    }
    Ok(())
}

/// Read one event, or return `None` if the queue is empty.
pub fn next_window_event(window: ObjectHandle) -> Result<Option<EventRecord>> {
    let mut event = EventRecord::default();
    let mut required = 0;
    let status = unsafe {
        window_pop_event(
            window,
            EVENT_RECORD_VERSION,
            (&raw mut event).cast(),
            size_of::<EventRecord>() as u32,
            &mut required,
        )
    };
    match status {
        Ok(()) => Ok(Some(event)),
        Err(STATUS_END) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Wait up to `timeout_milliseconds` until the window has a queued event.
/// A timeout of `0` checks the queue once without waiting;
/// [`WAIT_WITHOUT_TIME_LIMIT`] waits until an event arrives.
/// Returns `Ok(true)` if an event is queued, or `Ok(false)` on timeout.
pub fn wait_window_event(window: ObjectHandle, timeout_milliseconds: u32) -> Result<bool> {
    match unsafe { window_wait_event(window, timeout_milliseconds) } {
        Ok(()) => Ok(true),
        Err(STATUS_END) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Wait up to `timeout_milliseconds` for an event, then pop the oldest one.
/// A timeout of `0` checks the queue once without waiting;
/// [`WAIT_WITHOUT_TIME_LIMIT`] waits until an event arrives.
pub fn wait_for_window_event(
    window: ObjectHandle,
    timeout_milliseconds: u32,
) -> Result<Option<EventRecord>> {
    if let Some(event) = next_window_event(window)? {
        return Ok(Some(event));
    }
    if timeout_milliseconds == 0 || !wait_window_event(window, timeout_milliseconds)? {
        return Ok(None);
    }
    next_window_event(window)
}

/// Read a NUL-terminated string with a graphics output call. Reuse the
/// supplied buffer and grow it to the required size on a short read.
pub fn read_graphics_string(
    buffer: &mut Vec<u8>,
    mut read: impl FnMut(*mut i8, u32, *mut u32) -> Result<()>,
) -> Result<&CStr> {
    loop {
        let capacity = u32::try_from(buffer.len()).map_err(|_| STATUS_RESOURCE_LIMIT)?;
        let mut required = 0;
        match read(buffer.as_mut_ptr().cast(), capacity, &mut required) {
            Ok(()) => {
                let bytes = buffer
                    .get(..required as usize)
                    .ok_or(STATUS_INVALID_VALUE)?;
                return CStr::from_bytes_with_nul(bytes).map_err(|_| STATUS_INVALID_VALUE);
            }
            Err(STATUS_BUFFER_TOO_SMALL) if required > capacity => {
                let length = required as usize;
                buffer
                    .try_reserve_exact(length - buffer.len())
                    .map_err(|_| STATUS_RESOURCE_LIMIT)?;
                buffer.resize(length, 0);
            }
            Err(error) => return Err(error),
        }
    }
}
