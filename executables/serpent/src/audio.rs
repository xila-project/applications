//! Playback of the short tones through `/devices/audio/playback`.
//!
//! The device is optional. [`Audio::open`] fails when the device does not
//! exist or has a format that the game does not support, and the game then runs
//! without sound.

use device::audio::{GET_CONFIGURATION, GET_WRITABLE, SET_VOLUME, START, STOP, SampleFormat};
use serpent::tone::{Note, Tone};
use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
};
use wasm::control_with_retries;

const VOLUME: u8 = 60;
/// Frames in one write. The block buffers are on the stack of `pump`.
const BLOCK_FRAMES: usize = 128;
const MAXIMUM_CHANNELS: usize = 2;
/// Blocks per call of `pump`: 4 blocks hold at least 10 ms at 48 kHz.
const BLOCKS_PER_PUMP: usize = 4;

pub struct Audio {
    file: File,
    tone: Tone,
    channels: usize,
}

impl Audio {
    pub fn open() -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/devices/audio/playback")?;
        let configuration = control_with_retries(&file, GET_CONFIGURATION, ())?;
        let sample_rate = configuration.sample_rate;
        let channels = usize::from(configuration.channels);
        if sample_rate == 0
            || configuration.sample_format() != Ok(SampleFormat::F32)
            || !(1..=MAXIMUM_CHANNELS).contains(&channels)
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "unsupported audio configuration",
            ));
        }
        control_with_retries(&file, SET_VOLUME, VOLUME)?;
        control_with_retries(&file, START, ())?;
        Ok(Self {
            file,
            tone: Tone::new(sample_rate),
            channels,
        })
    }

    /// Start a sequence of notes. It replaces the sequence that plays.
    pub fn play(&mut self, notes: &'static [Note]) {
        self.tone.start(notes);
    }

    /// Return whether a sequence still waits for the device.
    pub fn is_playing(&self) -> bool {
        self.tone.is_playing()
    }

    /// Write the next blocks of the sequence that the device accepts now. An
    /// error ends the sequence.
    pub fn pump(&mut self) {
        if self.write_blocks().is_err() {
            self.tone.start(&[]);
        }
    }

    fn write_blocks(&mut self) -> io::Result<()> {
        let frame_bytes = self.channels * size_of::<f32>();
        let mut samples = [0f32; BLOCK_FRAMES * MAXIMUM_CHANNELS];
        let mut bytes = [0u8; BLOCK_FRAMES * MAXIMUM_CHANNELS * size_of::<f32>()];
        for _ in 0..BLOCKS_PER_PUMP {
            if !self.tone.is_playing() {
                break;
            }
            let writable = match control_with_retries(&self.file, GET_WRITABLE, ()) {
                Ok(writable) => writable as usize,
                // A busy device is full for this turn.
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(error),
            };
            let frames = (writable / frame_bytes).min(BLOCK_FRAMES);
            if frames == 0 {
                break;
            }
            let rendered = self
                .tone
                .render(&mut samples[..frames * self.channels], self.channels);
            let length = rendered * frame_bytes;
            let (chunks, _) = bytes.as_chunks_mut::<4>();
            for (chunk, sample) in chunks.iter_mut().zip(&samples[..rendered * self.channels]) {
                *chunk = sample.to_le_bytes();
            }
            match self.file.write(&bytes[..length]) {
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        let _ = control_with_retries(&self.file, STOP, ());
    }
}
