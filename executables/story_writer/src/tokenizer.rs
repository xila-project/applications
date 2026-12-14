//! The byte pair encoding tokenizer of llama2.c (`tokenizer.bin` files such as `tok512.bin`).

/// Token that starts a text. The model also writes it to end a story.
pub const BEGINNING_OF_TEXT: u32 = 1;
/// Token numbers 3 to 258 stand for the bytes 0 to 255 (`<0x00>` to `<0xFF>`).
const FIRST_BYTE_TOKEN: u32 = 3;

/// A vocabulary of token pieces with their merge scores.
///
/// The pieces are kept in one buffer, so the tokenizer of stories260K takes about 10 KB.
pub struct Tokenizer {
    bytes: Vec<u8>,
    /// End of each piece in `bytes`; a piece starts where the previous one ends.
    ends: Vec<u32>,
    scores: Vec<f32>,
}

impl Tokenizer {
    /// Parse a llama2.c tokenizer file: a little-endian `i32` maximum piece length, then for
    /// each token a `f32` score, an `i32` length and the bytes of the piece. Returns `None` if
    /// the file does not hold exactly `vocabulary` tokens.
    pub fn parse(data: &[u8], vocabulary: usize) -> Option<Self> {
        let mut reader = data.get(4..)?;
        let mut take = |count: usize| -> Option<&[u8]> {
            let (head, tail) = reader.split_at_checked(count)?;
            reader = tail;
            Some(head)
        };
        let mut tokenizer = Self {
            bytes: Vec::with_capacity(data.len()),
            ends: Vec::with_capacity(vocabulary),
            scores: Vec::with_capacity(vocabulary),
        };
        for _ in 0..vocabulary {
            let score = f32::from_le_bytes(take(4)?.try_into().ok()?);
            let length = u32::from_le_bytes(take(4)?.try_into().ok()?);
            tokenizer.bytes.extend_from_slice(take(length as usize)?);
            tokenizer
                .ends
                .push(u32::try_from(tokenizer.bytes.len()).ok()?);
            tokenizer.scores.push(score);
        }
        take(1).is_none().then_some(tokenizer)
    }

    /// Number of tokens.
    pub fn len(&self) -> usize {
        self.ends.len()
    }

    /// `true` if the vocabulary has no token.
    pub fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }

    /// The bytes of `token`, as the file stores them.
    pub fn piece(&self, token: u32) -> Option<&[u8]> {
        let index = token as usize;
        let end = *self.ends.get(index)? as usize;
        let start = index
            .checked_sub(1)
            .map_or(0, |previous| self.ends[previous] as usize);
        Some(&self.bytes[start..end])
    }

    fn find(&self, piece: &[u8]) -> Option<u32> {
        (0..self.len() as u32).find(|&token| self.piece(token) == Some(piece))
    }

    /// Turn `text` into tokens, as llama2.c's `encode` does: the beginning of text token, a
    /// space before a text that is not empty, one token for each character of the vocabulary
    /// (or one byte token for each byte of the other characters), then the merges of the pair
    /// with the highest score, until no pair merges.
    pub fn encode(&self, text: &str) -> Vec<u32> {
        let mut tokens = vec![BEGINNING_OF_TEXT];
        if !text.is_empty()
            && let Some(space) = self.find(b" ")
        {
            tokens.push(space);
        }
        let mut buffer = [0; 4];
        for character in text.chars() {
            let bytes = character.encode_utf8(&mut buffer).as_bytes();
            match self.find(bytes) {
                Some(token) => tokens.push(token),
                None => tokens.extend(bytes.iter().map(|&byte| u32::from(byte) + FIRST_BYTE_TOKEN)),
            }
        }
        let mut pair = Vec::new();
        loop {
            let mut best: Option<(f32, usize, u32)> = None;
            for index in 0..tokens.len().saturating_sub(1) {
                pair.clear();
                pair.extend_from_slice(self.piece(tokens[index]).unwrap_or_default());
                pair.extend_from_slice(self.piece(tokens[index + 1]).unwrap_or_default());
                if let Some(token) = self.find(&pair) {
                    let score = self.scores[token as usize];
                    if best.is_none_or(|(best_score, ..)| score > best_score) {
                        best = Some((score, index, token));
                    }
                }
            }
            let Some((_, index, token)) = best else {
                return tokens;
            };
            tokens[index] = token;
            tokens.remove(index + 1);
        }
    }

    /// The bytes that `token` adds to the text after `previous`, as llama2.c's `decode` does:
    /// a byte token gives its byte, and the space at the start of the first piece of a text is
    /// left out.
    pub fn decode<'a>(&'a self, previous: u32, token: u32, byte: &'a mut [u8; 1]) -> &'a [u8] {
        let Some(mut piece) = self.piece(token) else {
            return &[];
        };
        if previous == BEGINNING_OF_TEXT
            && let Some(rest) = piece.strip_prefix(b" ")
        {
            piece = rest;
        }
        if let Some(value) = byte_piece(piece) {
            byte[0] = value;
            return byte;
        }
        piece
    }
}

/// The byte of a `<0xXX>` piece.
fn byte_piece(piece: &[u8]) -> Option<u8> {
    let digits = piece.strip_prefix(b"<0x")?.strip_suffix(b">")?;
    if digits.len() != 2 {
        return None;
    }
    u8::from_str_radix(core::str::from_utf8(digits).ok()?, 16).ok()
}
