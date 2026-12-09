//! Playback of the short tones through `/devices/audio/playback`.
//!
//! The device is optional. [`Audio::open`] fails when the device does not
//! exist or has a format that the game does not support, and the game then runs
//! without sound.

use serpent::tone::{Note, Tone};
use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    os::fd::AsRawFd,
    thread::sleep,
    time::Duration,
};

const fn control_identifier(direction: u32, payload_size: u32, number: u8) -> u32 {
    direction | (payload_size << 16) | ((b'A' as u32) << 8) | number as u32
}

// The controls of the audio device (see the synth application).
const GET_CONFIGURATION: u32 = control_identifier(1 << 30, 8, 0x02);
const GET_WRITABLE: u32 = control_identifier(1 << 30, 4, 0x03);
const SET_VOLUME: u32 = control_identifier(2 << 30, 1, 0x04);
const START: u32 = control_identifier(2 << 30, 0, 0x06);
const STOP: u32 = control_identifier(2 << 30, 0, 0x07);

/// Value of the format field for 32-bit float samples.
const FORMAT_FLOAT_32: u8 = 4;
const VOLUME: u8 = 60;
/// Frames in one write. The block buffers are on the stack of `pump`.
const BLOCK_FRAMES: usize = 128;
const MAXIMUM_CHANNELS: usize = 2;
/// Blocks per call of `pump`: 4 blocks hold at least 10 ms at 48 kHz.
const BLOCKS_PER_PUMP: usize = 4;

#[repr(align(16))]
struct Aligned<T>(T);

fn call_control(
    file: &File,
    command: u32,
    input: *const u8,
    input_length: usize,
    output: *mut u8,
    output_length: usize,
) -> io::Result<()> {
    const RETRIES: usize = 8;
    for attempt in 0..=RETRIES {
        let result = unsafe {
            wasm::fd_control(
                file.as_raw_fd(),
                command,
                input,
                input_length as u32,
                output,
                output_length as u32,
            )
        };
        if result == 0 {
            return Ok(());
        }
        let error = io::Error::from_raw_os_error(result);
        if error.kind() != io::ErrorKind::WouldBlock || attempt == RETRIES {
            return Err(error);
        }
        sleep(Duration::from_millis(1));
    }
    unreachable!()
}

fn read_control<T>(file: &File, command: u32, output: &mut Aligned<T>) -> io::Result<()> {
    let input = Aligned(());
    call_control(
        file,
        command,
        core::ptr::from_ref(&input).cast(),
        0,
        core::ptr::from_mut(output).cast(),
        size_of::<T>(),
    )
}

fn write_control<T>(file: &File, command: u32, input_value: T) -> io::Result<()> {
    let input = Aligned(input_value);
    let mut output = Aligned(());
    call_control(
        file,
        command,
        core::ptr::from_ref(&input).cast(),
        size_of::<T>(),
        core::ptr::from_mut(&mut output).cast(),
        0,
    )
}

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
        // Layout of the configuration: sample rate (u32), channels (u8),
        // format (u8), two reserved bytes.
        let mut configuration = Aligned([0u8; 8]);
        read_control(&file, GET_CONFIGURATION, &mut configuration)?;
        let [r0, r1, r2, r3, channels, format, ..] = configuration.0;
        let sample_rate = u32::from_le_bytes([r0, r1, r2, r3]);
        let channels = usize::from(channels);
        if sample_rate == 0
            || format != FORMAT_FLOAT_32
            || !(1..=MAXIMUM_CHANNELS).contains(&channels)
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "unsupported audio configuration",
            ));
        }
        write_control(&file, SET_VOLUME, VOLUME)?;
        write_control(&file, START, ())?;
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
            let mut writable = Aligned(0u32);
            match read_control(&self.file, GET_WRITABLE, &mut writable) {
                Ok(()) => {}
                // A busy device is full for this turn.
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(error),
            }
            let frames = (writable.0 as usize / frame_bytes).min(BLOCK_FRAMES);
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
        let _ = write_control(&self.file, STOP, ());
    }
}
