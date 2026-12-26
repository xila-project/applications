use super::GuestValue;

#[cfg(all(feature = "memory_32", not(feature = "memory_64")))]
pub type WasiIsize = i32;
#[cfg(feature = "memory_64")]
pub type WasiIsize = i64;

#[cfg(all(feature = "memory_32", not(feature = "memory_64")))]
pub type WasmUsize = u32;
#[cfg(feature = "memory_64")]
pub type WasmUsize = u64;

#[cfg(all(feature = "memory_32", not(feature = "memory_64")))]
pub type WasmAddress = u32;
#[cfg(feature = "memory_64")]
pub type WasmAddress = u64;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct WasiVector<Word = WasmUsize> {
    pub buffer: Word,
    pub length: Word,
}

impl WasiVector {
    pub fn new(buffer: WasmAddress, length: WasmUsize) -> Self {
        Self { buffer, length }
    }
}

pub(crate) mod sealed {
    /// Keeps guest ABI codecs under this crate's control.
    pub trait Sealed {}
}

impl<Word: GuestValue> sealed::Sealed for WasiVector<Word> {}
impl<Word: GuestValue> GuestValue for WasiVector<Word> {
    const SIZE: usize = 2 * Word::SIZE;

    fn decode(bytes: &[u8]) -> Self {
        Self {
            buffer: Word::decode(&bytes[..Word::SIZE]),
            length: Word::decode(&bytes[Word::SIZE..]),
        }
    }

    fn encode(self, bytes: &mut [u8]) {
        self.buffer.encode(&mut bytes[..Word::SIZE]);
        self.length.encode(&mut bytes[Word::SIZE..]);
    }
}
