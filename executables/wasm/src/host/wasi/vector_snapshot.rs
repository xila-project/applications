use crate::host::{
    GuestMemoryAccess,
    translation::{GuestValue, WasiVector},
    wasi_error::Error,
    wasi_limits::MAXIMUM_IOVECS,
};

/// Copy the first `MAXIMUM_IOVECS` entries of the iovec table at `table` and
/// validate the output pointer and every buffer, before any byte moves.
///
/// The transfer then uses only this copy (xila-project/applications#318). A
/// data buffer may overlap the table: bytes read into it change guest memory,
/// but not the vectors of the call in progress. The buffers are processed in
/// table order. The result count is written after the transfer and may overlap
/// the table or a data buffer. Entries past `MAXIMUM_IOVECS` are never read; the short count
/// tells the guest to continue.
pub(super) fn snapshot_vectors<'snapshot, Word: GuestValue + Into<u64>>(
    guest: &(impl GuestMemoryAccess + ?Sized),
    table: Word,
    count: Word,
    output: Word,
    snapshot: &'snapshot mut [WasiVector<Word>; MAXIMUM_IOVECS],
) -> Result<&'snapshot [WasiVector<Word>], Error> {
    let count = count.into().min(MAXIMUM_IOVECS as u64) as usize;
    let stride = WasiVector::<Word>::SIZE;
    let length = guest.byte_len();
    let output = output.into();
    let table = table.into();
    checked_range(length, output, Word::SIZE as u64)?;
    checked_range(length, table, (count * stride) as u64)?;

    let vectors = &mut snapshot[..count];
    let mut buffer = [0; 2 * core::mem::size_of::<u64>()];
    let buffer = &mut buffer[..stride];
    for (index, destination) in vectors.iter_mut().enumerate() {
        guest
            .read_bytes(table + (index * stride) as u64, buffer)
            .ok_or(Error::Fault)?;
        let vector = WasiVector::<Word>::decode(buffer);
        checked_range(length, vector.buffer.into(), vector.length.into())?;
        *destination = vector;
    }
    Ok(vectors)
}

pub(super) fn checked_range(
    memory_length: usize,
    offset: u64,
    length: u64,
) -> Result<core::ops::Range<usize>, Error> {
    if offset == 0 && length != 0 {
        return Err(Error::Fault);
    }
    let start = usize::try_from(offset).map_err(|_| Error::Fault)?;
    let length = usize::try_from(length).map_err(|_| Error::Fault)?;
    let end = start
        .checked_add(length)
        .filter(|end| *end <= memory_length)
        .ok_or(Error::Fault)?;
    Ok(start..end)
}
