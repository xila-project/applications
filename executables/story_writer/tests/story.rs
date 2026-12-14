use story_writer::{
    Generation, Layout, Tensor, VOCABULARY, fill_mask,
    sampler::{Sampler, greedy},
    tokenizer::{BEGINNING_OF_TEXT, Tokenizer},
};

const TOKENIZER: &[u8] = include_bytes!("../data/tok512.bin");
const MODEL: &[u8] = include_bytes!("../data/stories260K.tflite");

/// The 32 tokens that LiteRT's reference kernels compute with greedy decoding after token 1,
/// for `data/stories260K.tflite` (nanoglia's `golden.py`, 13 December 2026).
const GREEDY: [u32; 32] = [
    403, 407, 261, 378, 432, 383, 286, 261, 376, 298, 315, 421, 395, 317, 426, 338, 401, 396, 267,
    337, 410, 408, 419, 292, 411, 322, 265, 282, 295, 433, 426, 385,
];

fn tokenizer() -> Tokenizer {
    Tokenizer::parse(TOKENIZER, VOCABULARY).unwrap()
}

fn decode(tokenizer: &Tokenizer, tokens: &[u32]) -> String {
    let mut text = Vec::new();
    let mut previous = BEGINNING_OF_TEXT;
    for &token in tokens {
        let mut byte = [0];
        text.extend_from_slice(tokenizer.decode(previous, token, &mut byte));
        previous = token;
    }
    String::from_utf8(text).unwrap()
}

#[test]
fn model_file_is_a_tensorflow_lite_flatbuffer() {
    assert_eq!(&MODEL[4..8], b"TFL3");
}

#[test]
fn tokenizer_reads_the_whole_vocabulary() {
    let tokenizer = tokenizer();
    assert_eq!(tokenizer.len(), VOCABULARY);
    assert_eq!(tokenizer.piece(BEGINNING_OF_TEXT), Some(&b"\n<s>\n"[..]));
    assert!(Tokenizer::parse(TOKENIZER, VOCABULARY + 1).is_none());
    assert!(Tokenizer::parse(&TOKENIZER[..TOKENIZER.len() - 1], VOCABULARY).is_none());
}

#[test]
fn greedy_tokens_of_the_model_decode_to_a_story() {
    assert_eq!(
        decode(&tokenizer(), &GREEDY),
        "Once upon a time, there was a little girl named Lily. She loved to play outside in \
         the park. One"
    );
}

#[test]
fn prompt_encodes_to_the_tokens_the_model_writes() {
    // The model writes " Once upon a time" as its first four tokens.
    let tokenizer = tokenizer();
    assert_eq!(
        tokenizer.encode("Once upon a time"),
        [BEGINNING_OF_TEXT, 403, 407, 261, 378]
    );
    assert_eq!(tokenizer.encode(""), [BEGINNING_OF_TEXT]);
}

#[test]
fn characters_outside_the_vocabulary_become_byte_tokens() {
    let tokenizer = tokenizer();
    // No piece of the vocabulary holds these characters: each UTF-8 byte becomes a byte token
    // (3 plus the byte), and the text decodes back. The space at the start of a text is left
    // out, as in llama2.c.
    let tokens = tokenizer.encode("日本");
    assert!(tokens[2..].iter().all(|token| (3..259).contains(token)));
    assert_eq!(decode(&tokenizer, &tokens[1..]), "日本");
}

#[test]
fn greedy_sampler_picks_the_largest_logit() {
    let mut logits = [0.5, 3.0, -1.0, 3.0];
    assert_eq!(greedy(&logits), 1);
    assert_eq!(Sampler::new(0.0, 0.9, 7).sample(&mut logits), 1);
}

#[test]
fn top_p_sampler_stays_in_the_nucleus() {
    let mut sampler = Sampler::new(1.0, 0.9, 42);
    for _ in 0..200 {
        // Token 2 has almost all the probability; token 0 is far outside the nucleus.
        let mut logits = [-20.0, 0.0, 8.0, 1.0];
        let token = sampler.sample(&mut logits);
        assert_ne!(token, 0);
        assert!(token < 4);
    }
}

#[test]
fn sampler_falls_back_to_greedy_on_nan_or_infinite_logits() {
    let mut sampler = Sampler::new(1.0, 0.9, 3);
    for mut logits in [
        [f32::NAN; 4],
        [f32::NEG_INFINITY; 4],
        [0.0, f32::INFINITY, 1.0, 2.0],
    ] {
        // The empty nucleus must not panic; the result is a valid token index.
        assert!(sampler.sample(&mut logits) < 4);
    }
    // The fallback picks the largest original logit, not a probability.
    assert_eq!(sampler.sample(&mut [0.0, f32::INFINITY, 1.0, 2.0]), 1);
    assert_eq!(sampler.sample(&mut [1.0, f32::NAN, 5.0]), 2);
    assert_eq!(greedy(&[f32::NAN; 4]), 0);
    assert_eq!(greedy(&[f32::NEG_INFINITY, 1.0]), 1);
}

#[test]
fn layout_accepts_the_export_recipe_and_rejects_other_models() {
    let cache = [1, 128, 4, 8];
    let inputs = [
        Tensor {
            data_type: 2,
            dimensions: &[1, 1],
        },
        Tensor {
            data_type: 2,
            dimensions: &[1],
        },
        Tensor {
            data_type: 0,
            dimensions: &cache,
        },
        Tensor {
            data_type: 0,
            dimensions: &[1, 1, 1, 128],
        },
    ];
    let logits = Tensor {
        data_type: 0,
        dimensions: &[1, 1, 512],
    };
    let layout = Layout::check(&inputs, logits).unwrap();
    assert_eq!(layout.mask_input, 3);
    assert_eq!(layout.cache_length, 128);
    let other = Tensor {
        data_type: 0,
        dimensions: &[1, 10],
    };
    assert!(Layout::check(&inputs, other).is_none());
    assert!(Layout::check(&inputs[..1], logits).is_none());
}

#[test]
fn mask_shows_the_positions_up_to_the_current_one() {
    let mut mask = [0xff; 4 * 4];
    fill_mask(&mut mask, 1);
    let values: Vec<f32> = mask
        .as_chunks::<4>()
        .0
        .iter()
        .map(|value| f32::from_le_bytes(*value))
        .collect();
    assert_eq!(values, [0.0, 0.0, f32::NEG_INFINITY, f32::NEG_INFINITY]);
}

#[test]
fn generation_reads_the_prompt_then_samples() {
    let tokenizer = tokenizer();
    let mut sampler = Sampler::new(0.0, 0.9, 1);
    let mut generation = Generation::new(&tokenizer, "Once upon a time", 8);
    let mut logits = [0.0; VOCABULARY];
    // The prompt has five tokens: four steps read it without a choice.
    for expected in [403, 407, 261, 378] {
        assert!(generation.in_prompt());
        assert_eq!(generation.advance(&mut logits, &mut sampler), None);
        assert_eq!(generation.input().0, expected);
    }
    logits[432] = 1.0;
    assert_eq!(
        generation.advance(&mut logits, &mut sampler),
        Some((378, 432))
    );
    assert!(!generation.finished());
    // The beginning of text token ends the story.
    let mut logits = [0.0; VOCABULARY];
    logits[BEGINNING_OF_TEXT as usize] = 1.0;
    generation.advance(&mut logits, &mut sampler);
    assert!(generation.finished());
}

#[test]
fn generation_stops_when_the_caches_are_full() {
    let tokenizer = tokenizer();
    let mut sampler = Sampler::new(0.0, 0.9, 1);
    let mut generation = Generation::new(&tokenizer, "", 3);
    let mut steps = 0;
    while !generation.finished() {
        let mut logits = [0.0; VOCABULARY];
        logits[400] = 1.0;
        generation.advance(&mut logits, &mut sampler);
        steps += 1;
    }
    assert_eq!(steps, 3);
}
