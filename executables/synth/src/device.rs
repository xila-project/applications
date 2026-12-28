use device::audio::{GET_CONFIGURATION, GET_VOLUME, GET_WRITABLE, SET_VOLUME, START, STOP};
use std::{
    fs::{File, OpenOptions},
    io,
};

use synth::{Instrument, PcmWriter};
use wasm::control_with_retries as control;

pub struct AudioOutput {
    file: WasiPcmFile,
    instrument: Instrument,
    started: bool,
}

impl AudioOutput {
    pub fn open() -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/devices/audio/playback")?;

        let configuration = control(&file, GET_CONFIGURATION, ())?;
        let instrument = Instrument::new(configuration).map_err(|error| match error {
            synth::ConfigurationError::Invalid => {
                io::Error::new(io::ErrorKind::InvalidData, "invalid audio configuration")
            }
            synth::ConfigurationError::Unsupported => io::Error::new(
                io::ErrorKind::Unsupported,
                "unsupported audio configuration",
            ),
        })?;

        control(&file, GET_VOLUME, ())?;
        control(&file, SET_VOLUME, 70)?;
        control(&file, START, ())?;

        Ok(Self {
            file: WasiPcmFile(file),
            instrument,
            started: true,
        })
    }

    pub fn note_on(&mut self, note: u8) {
        self.instrument.note_on(note);
    }

    pub fn note_off(&mut self, note: u8) {
        self.instrument.note_off(note);
    }

    pub fn set_waveform(&mut self, waveform: nanoaudio_synth::Waveform) {
        self.instrument.set_waveform(waveform);
    }

    pub fn set_volume(&mut self, volume: u8) -> io::Result<()> {
        control(&self.file.0, SET_VOLUME, volume)
    }

    pub fn stop_all(&mut self) {
        self.instrument.stop_all();
        // Already submitted PCM drains through the bounded device queue.
    }

    /// Returns true while [`AudioOutput::pump`] has audio to submit.
    pub fn is_sounding(&self) -> bool {
        self.instrument.is_sounding()
    }

    /// Fills the device queue for this turn; returns the blocks submitted.
    pub fn pump(&mut self) -> io::Result<usize> {
        self.instrument.fill(&mut self.file, |file| {
            match control(&file.0, GET_WRITABLE, ()) {
                Ok(writable) => Ok(writable as usize),
                // A busy device is full for this turn.
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(0),
                Err(error) => Err(error),
            }
        })
    }
}

struct WasiPcmFile(File);

impl PcmWriter for WasiPcmFile {
    type Error = io::Error;

    fn write_pcm(&mut self, bytes: &[u8]) -> Result<usize, Self::Error> {
        match io::Write::write(&mut self.0, bytes) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(0),
            result => result,
        }
    }

    fn invalid_write(&self) -> Self::Error {
        io::Error::new(io::ErrorKind::InvalidData, "audio write split a PCM frame")
    }
}

impl Drop for AudioOutput {
    fn drop(&mut self) {
        self.instrument.stop_all();
        if self.started {
            let _ = control(&self.file.0, STOP, ());
            self.started = false;
        }
    }
}
