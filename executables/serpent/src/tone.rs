//! Generator of the short tones of the game.
//!
//! The generator produces a square wave as 32-bit float samples, without
//! allocation. A note fades out linearly over its last quarter, so that two
//! notes do not click.

/// A note. A frequency of 0 is a rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Note {
    pub frequency_hertz: u16,
    pub duration_milliseconds: u16,
}

const fn note(frequency_hertz: u16, duration_milliseconds: u16) -> Note {
    Note {
        frequency_hertz,
        duration_milliseconds,
    }
}

/// Played when the line eats food: a rising pair.
pub const EAT: &[Note] = &[note(660, 50), note(880, 70)];
/// Played at game over: a falling triple.
pub const GAME_OVER: &[Note] = &[note(440, 120), note(330, 120), note(220, 260)];

/// Peak amplitude, from 0.0 to 1.0. The value is low, because the playback
/// device has no limiter and the square wave is loud.
const AMPLITUDE: f32 = 0.12;

#[derive(Clone, Copy, Debug)]
pub struct Tone {
    notes: &'static [Note],
    index: usize,
    /// Samples played of the current note.
    position: u32,
    /// Phase of the wave, where `u32::MAX + 1` is one period.
    phase: u32,
    sample_rate: u32,
}

impl Tone {
    /// Create a silent generator for a sample rate in hertz (not zero).
    pub const fn new(sample_rate: u32) -> Self {
        Self {
            notes: &[],
            index: 0,
            position: 0,
            phase: 0,
            sample_rate,
        }
    }

    /// Start a sequence of notes. It replaces the sequence that plays.
    pub fn start(&mut self, notes: &'static [Note]) {
        self.notes = notes;
        self.index = 0;
        self.position = 0;
        self.phase = 0;
    }

    pub fn is_playing(&self) -> bool {
        self.index < self.notes.len()
    }

    fn note_samples(&self, note: Note) -> u32 {
        (u64::from(self.sample_rate) * u64::from(note.duration_milliseconds) / 1000) as u32
    }

    /// Write whole frames of interleaved samples to `output`. Returns the
    /// number of frames written, which is less than the capacity at the end of
    /// the sequence. `channels` must not be zero.
    pub fn render(&mut self, output: &mut [f32], channels: usize) -> usize {
        let mut frames = 0;
        for frame in output.chunks_exact_mut(channels) {
            let Some(&note) = self.notes.get(self.index) else {
                break;
            };
            let length = self.note_samples(note);
            let sample = if note.frequency_hertz == 0 {
                0.0
            } else {
                let remaining = length - self.position;
                let fade = length / 4;
                let envelope = if remaining >= fade || fade == 0 {
                    1.0
                } else {
                    remaining as f32 / fade as f32
                };
                let level = AMPLITUDE * envelope;
                let value = if self.phase < 1 << 31 { level } else { -level };
                let step = (u64::from(note.frequency_hertz) << 32) / u64::from(self.sample_rate);
                self.phase = self.phase.wrapping_add(step as u32);
                value
            };
            frame.fill(sample);
            frames += 1;
            self.position += 1;
            if self.position >= length {
                self.index += 1;
                self.position = 0;
                self.phase = 0;
            }
        }
        frames
    }
}
