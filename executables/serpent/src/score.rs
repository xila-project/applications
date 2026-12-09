//! File format of the best score.
//!
//! The file has eight bytes: the magic `SRPT` and the best score as a
//! little-endian `u32`. A file of any other size or magic is invalid.

pub const FILE_SIZE: usize = 8;
const MAGIC: [u8; 4] = *b"SRPT";

pub fn encode(best: u32) -> [u8; FILE_SIZE] {
    let mut bytes = [0; FILE_SIZE];
    bytes[..4].copy_from_slice(&MAGIC);
    bytes[4..].copy_from_slice(&best.to_le_bytes());
    bytes
}

/// Return the stored best score, or 0 when the content is invalid.
pub fn decode(bytes: &[u8]) -> u32 {
    match bytes {
        [m0, m1, m2, m3, s0, s1, s2, s3] if [*m0, *m1, *m2, *m3] == MAGIC => {
            u32::from_le_bytes([*s0, *s1, *s2, *s3])
        }
        _ => 0,
    }
}
