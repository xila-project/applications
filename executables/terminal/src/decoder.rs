/// The text of an invalid sequence, as in `xila::shared::utf8::utf8_chunks`.
/// The terminal font has no glyph for U+FFFD.
const REPLACEMENT: &str = "?";

/// Decodes the bytes of successive writes.
///
/// A program can cut a character between two writes. The decoder keeps the start
/// of this character, at most three bytes, until the next write.
#[derive(Default)]
pub(crate) struct Decoder {
    partial: [u8; 3],
    length: u8,
}

impl Decoder {
    /// Calls `emit` for each piece of text that `bytes` completes. An invalid
    /// sequence gives `?`.
    pub fn decode(&mut self, mut bytes: &[u8], mut emit: impl FnMut(&str)) {
        // Complete the character that an earlier write cut.
        while self.length != 0 {
            let Some((&byte, rest)) = bytes.split_first() else {
                return;
            };
            let length = usize::from(self.length);
            let mut character = [0; 4];
            character[..length].copy_from_slice(&self.partial[..length]);
            character[length] = byte;
            match core::str::from_utf8(&character[..=length]) {
                Ok(text) => {
                    emit(text);
                    self.length = 0;
                    bytes = rest;
                }
                // Four bytes are never incomplete, so `partial` has the space.
                Err(error) if error.error_len().is_none() => {
                    self.partial[length] = byte;
                    self.length += 1;
                    bytes = rest;
                }
                // The byte does not continue the character. Decode it again.
                Err(_) => {
                    emit(REPLACEMENT);
                    self.length = 0;
                }
            }
        }

        let end = bytes.as_ptr_range().end;
        for chunk in bytes.utf8_chunks() {
            if !chunk.valid().is_empty() {
                emit(chunk.valid());
            }
            let invalid = chunk.invalid();
            if invalid.is_empty() {
                continue;
            }
            // Keep an incomplete character only at the end of the write.
            if invalid.as_ptr_range().end == end
                && matches!(core::str::from_utf8(invalid), Err(error) if error.error_len().is_none())
            {
                self.partial[..invalid.len()].copy_from_slice(invalid);
                self.length = invalid.len() as u8;
            } else {
                emit(REPLACEMENT);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;

    fn decode(writes: &[&[u8]]) -> String {
        let mut decoder = Decoder::default();
        let mut text = String::new();
        for write in writes {
            decoder.decode(write, |piece| text.push_str(piece));
        }
        text
    }

    #[test]
    fn a_character_cut_at_any_byte_is_whole() {
        let bytes = "aé✓😀z".as_bytes();
        for first in 0..=bytes.len() {
            for second in first..=bytes.len() {
                let writes = [&bytes[..first], &bytes[first..second], &bytes[second..]];
                assert_eq!(decode(&writes), "aé✓😀z", "cut at {first} and {second}");
            }
        }
    }

    #[test]
    fn a_character_that_the_next_write_does_not_complete_is_replaced_once() {
        assert_eq!(decode(&[b"\xE2\x9C", b"ok"]), "?ok");
        assert_eq!(decode(&[b"\xE2", "é".as_bytes()]), "?é");
        assert_eq!(decode(&[b"\xF0\x9F", b"\xC3", b"\xA9"]), "?é");
    }

    #[test]
    fn invalid_bytes_are_not_kept() {
        assert_eq!(decode(&[b"a\xFF"]), "a?");
        assert_eq!(decode(&[b"\x9C\x93"]), "??");
        // A surrogate is invalid from its second byte.
        assert_eq!(decode(&[b"\xED", b"\xA0"]), "??");
    }
}
