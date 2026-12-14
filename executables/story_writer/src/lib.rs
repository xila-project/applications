//! Story Writer: a tiny language model writes a short story from a prompt, one token at a time.
//!
//! This library holds the parts that do not need the device: the tokenizer, the sampler, the
//! check of the model inputs and outputs, and the generation loop. The guest binary drives the
//! model through the neural network loader node.

pub mod sampler;
pub mod tokenizer;

use sampler::Sampler;
use tokenizer::{BEGINNING_OF_TEXT, Tokenizer};

/// Runtime loader node of the neural network device.
pub const LOADER_PATH: &str = "/devices/nn/cpu";
/// Tokens of the vocabulary of stories260K (`tok512`).
pub const VOCABULARY: usize = 512;
/// Temperature and top-p of the samples of llama2.c's model card for stories260K.
pub const TEMPERATURE: f32 = 1.0;
pub const TOP_P: f32 = 0.9;

/// TensorFlow Lite tensor type codes.
const FLOAT32: u32 = 0;
const INT32: u32 = 2;

/// The type and shape of one tensor of the model.
#[derive(Clone, Copy)]
pub struct Tensor<'a> {
    pub data_type: u32,
    pub dimensions: &'a [i32],
}

/// The inputs and outputs that Story Writer uses, in the order of nanoglia's export recipe
/// (`tools/llm-export`): inputs `tokens`, `input_pos`, the key and value caches, then `mask`;
/// output `logits` first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub token_input: u32,
    pub position_input: u32,
    pub mask_input: u32,
    pub logits_output: u32,
    /// Positions of the caches: the prompt and the story together.
    pub cache_length: usize,
}

impl Layout {
    /// Check the types and shapes of the inputs and of the first output. Returns `None` for a
    /// model of another form.
    pub fn check(inputs: &[Tensor<'_>], logits: Tensor<'_>) -> Option<Self> {
        let [token, position, .., mask] = inputs else {
            return None;
        };
        let cache_length = match mask.dimensions {
            [1, 1, 1, length] => usize::try_from(*length).ok().filter(|&length| length > 0)?,
            _ => return None,
        };
        let valid = token.data_type == INT32
            && token.dimensions == [1, 1]
            && position.data_type == INT32
            && position.dimensions == [1]
            && mask.data_type == FLOAT32
            && logits.data_type == FLOAT32
            && logits.dimensions == [1, 1, VOCABULARY as i32];
        valid.then_some(Self {
            token_input: 0,
            position_input: 1,
            mask_input: (inputs.len() - 1) as u32,
            logits_output: 0,
            cache_length,
        })
    }
}

/// Write the attention mask of `position`: 0 for the positions up to `position`, minus infinity
/// after, as little-endian float32 values.
pub fn fill_mask(mask: &mut [u8], position: usize) {
    for (index, value) in mask.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let visible = if index <= position {
            0.0
        } else {
            f32::NEG_INFINITY
        };
        *value = visible.to_le_bytes();
    }
}

/// One story: the tokens of the prompt, then the tokens that the model writes.
///
/// Each step gives the model the token of [`Self::input`]. While the prompt lasts, the next
/// token is the next token of the prompt; after it, the sampler chooses it from the logits.
pub struct Generation {
    prompt: Vec<u32>,
    position: usize,
    token: u32,
    cache_length: usize,
}

impl Generation {
    pub fn new(tokenizer: &Tokenizer, prompt: &str, cache_length: usize) -> Self {
        let mut prompt = tokenizer.encode(prompt);
        // The story needs at least one position after the prompt.
        prompt.truncate(cache_length.saturating_sub(1).max(1));
        Self {
            token: prompt[0],
            prompt,
            position: 0,
            cache_length,
        }
    }

    /// The token and the position of the next step.
    pub fn input(&self) -> (u32, usize) {
        (self.token, self.position)
    }

    /// `true` while the model reads the prompt.
    pub fn in_prompt(&self) -> bool {
        self.position + 1 < self.prompt.len()
    }

    /// Take the logits of the step of [`Self::input`] and choose the next token. Returns the
    /// token that the model wrote after the prompt, or `None` while it reads the prompt.
    /// [`Self::finished`] tells when the story ends.
    pub fn advance(&mut self, logits: &mut [f32], sampler: &mut Sampler) -> Option<(u32, u32)> {
        let previous = self.token;
        self.position += 1;
        if let Some(&token) = self.prompt.get(self.position) {
            self.token = token;
            return None;
        }
        self.token = sampler.sample(logits);
        Some((previous, self.token))
    }

    /// `true` when the model wrote the beginning of text token, which ends a story, or when the
    /// caches are full.
    pub fn finished(&self) -> bool {
        (self.position >= self.prompt.len() && self.token == BEGINNING_OF_TEXT)
            || self.position >= self.cache_length
    }
}
