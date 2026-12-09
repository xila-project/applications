use crate::host::translation::{GuestMemory, GuestPointer, GuestSlice, WasiVector, WasmUsize};

#[cfg(not(feature = "wamr_host"))]
use super::{Error, limits::MAXIMUM_IOVECS};
#[cfg(feature = "wamr_host")]
use super::{wasi_error::Error, wasi_limits::MAXIMUM_IOVECS};

/// Copy the first `MAXIMUM_IOVECS` entries of the iovec table at `table` and
/// validate the output pointer and every buffer, before any byte moves.
///
/// The transfer then uses only this copy (xila-project/applications#318). A
/// data buffer may overlap the table: bytes read into it change guest memory,
/// but not the vectors of the call in progress. The buffers are processed in
/// table order. The result count is written after the transfer and may overlap
/// the table or a data buffer. Entries past `MAXIMUM_IOVECS` are never read; the short count
/// tells the guest to continue.
pub(super) fn snapshot_vectors<'snapshot>(
    guest: &GuestMemory<'_>,
    table: WasmUsize,
    count: WasmUsize,
    output: WasmUsize,
    snapshot: &'snapshot mut [WasiVector; MAXIMUM_IOVECS],
) -> Result<&'snapshot [WasiVector], Error> {
    guest
        .validate_pointer(GuestPointer::<WasmUsize>::new(output))
        .ok_or(Error::Fault)?;
    // Cap the count before converting it, so the behaviour does not depend on
    // the host width.
    let count = count.min(MAXIMUM_IOVECS as WasmUsize);
    let vectors = &mut snapshot[..count as usize];
    let table = guest
        .values(GuestSlice::<WasiVector>::new(table, count))
        .ok_or(Error::Fault)?;
    for (destination, vector) in vectors.iter_mut().zip(table) {
        guest
            .validate_slice(GuestSlice::<u8>::new(vector.buffer, vector.length))
            .ok_or(Error::Fault)?;
        *destination = vector;
    }
    Ok(vectors)
}
