//! Choice of the next token from the logits: greedy, or temperature and top-p (nucleus) sampling.

/// Chooses tokens with a temperature and top-p sampling, as llama2.c's `sample` does.
pub struct Sampler {
    temperature: f32,
    top_p: f32,
    state: u64,
    /// Probability and token of the candidates of one choice, kept to avoid an allocation per
    /// token.
    candidates: Vec<(f32, u32)>,
}

impl Sampler {
    /// A temperature of 0 always chooses the token with the largest logit. `seed` selects the
    /// random sequence; 0 is replaced by 1, which xorshift needs.
    pub fn new(temperature: f32, top_p: f32, seed: u64) -> Self {
        Self {
            temperature,
            top_p,
            state: seed.max(1),
            candidates: Vec::new(),
        }
    }

    /// Choose a token. `logits` is overwritten with the probabilities.
    pub fn sample(&mut self, logits: &mut [f32]) -> u32 {
        if self.temperature <= 0.0 {
            return greedy(logits);
        }
        // The fallback below needs the logits, which the next loops replace with probabilities.
        let best = greedy(logits);
        let largest = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        let mut sum = 0.0;
        for logit in logits.iter_mut() {
            *logit = ((*logit - largest) / self.temperature).exp();
            sum += *logit;
        }
        for probability in logits.iter_mut() {
            *probability /= sum;
        }
        let random = self.random();
        if self.top_p <= 0.0 || self.top_p >= 1.0 {
            return pick(logits.iter().copied().zip(0..), random, 1.0);
        }
        // Tokens below this probability cannot be in the nucleus: skip them before the sort.
        let cutoff = (1.0 - self.top_p) / (logits.len().max(2) - 1) as f32;
        self.candidates.clear();
        self.candidates.extend(
            logits
                .iter()
                .copied()
                .zip(0..)
                .filter(|&(probability, _)| probability >= cutoff),
        );
        if self.candidates.is_empty() {
            // NaN or infinite logits leave no candidate above the cutoff.
            return best;
        }
        self.candidates.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
        let mut cumulative = 0.0;
        let mut last = self.candidates.len().saturating_sub(1);
        for (index, (probability, _)) in self.candidates.iter().enumerate() {
            cumulative += probability;
            if cumulative > self.top_p {
                last = index;
                break;
            }
        }
        let nucleus = &self.candidates[..=last.min(self.candidates.len().saturating_sub(1))];
        let total = nucleus.iter().map(|(probability, _)| probability).sum();
        pick(nucleus.iter().copied(), random, total)
    }

    /// A random number in `0.0..1.0` (xorshift64*).
    fn random(&mut self) -> f32 {
        self.state ^= self.state >> 12;
        self.state ^= self.state << 25;
        self.state ^= self.state >> 27;
        let value = (self.state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as u32;
        value as f32 / (1 << 24) as f32
    }
}

/// The token with the largest logit (the first one on a tie). NaN never wins a comparison,
/// so this returns a valid index even when every logit is NaN.
pub fn greedy(logits: &[f32]) -> u32 {
    let mut best = (0, f32::NEG_INFINITY);
    for (token, &logit) in (0..).zip(logits) {
        if logit > best.1 {
            best = (token, logit);
        }
    }
    best.0
}

/// The candidate where the cumulative probability passes `random * total`.
fn pick(candidates: impl Iterator<Item = (f32, u32)>, random: f32, total: f32) -> u32 {
    let threshold = random * total;
    let mut cumulative = 0.0;
    let mut last = 0;
    for (probability, token) in candidates {
        cumulative += probability;
        last = token;
        if threshold < cumulative {
            return token;
        }
    }
    // Rounding can leave the threshold just above the sum.
    last
}
