//! A board for a test: GPIO lines that the test drives and reads, and temperature
//! sensors. Both can fail.

use core::task::{Context, Poll};
use embedded_hal::digital::{ErrorKind, ErrorType, InputPin, OutputPin, StatefulOutputPin};
use peripherals::{
    gpio::{
        EdgeInput, Edges, GpioController, InputConfig, LineCapabilities, LineId, OutputConfig,
        PinState,
    },
    one_wire::{Bus, MockBus, RomCode},
};
use portable_atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::Mutex;
use xila::io_error::Kind;

/// The states of a line.
pub const RELEASED: u8 = 0;
pub const INPUT: u8 = 1;
pub const LOW: u8 = 2;
pub const HIGH: u8 = 3;

/// The number of lines.
pub const LINES: u16 = 16;

#[derive(Default)]
struct Line {
    state: AtomicU8,
    /// The level that the test gives to an input.
    level: AtomicBool,
    changes: AtomicU8,
    reads: AtomicU32,
    is_broken: AtomicBool,
}

/// The answers of the temperature sensors.
#[derive(Clone, Copy, Default)]
pub enum Fault {
    #[default]
    None,
    /// No sensor drives the wire.
    NoAnswer,
    /// One bit is wrong.
    Damaged,
    /// The sensor lost its supply and did not measure: 85 degrees, with a valid
    /// checksum.
    NoSupply,
}

#[derive(Default)]
pub struct Board {
    lines: [Line; LINES as usize],
    fault: Mutex<Fault>,
}

impl Board {
    pub fn set_fault(&self, fault: Fault) {
        *self.fault.lock().unwrap() = fault;
    }

    /// Makes each read of a line fail, or repairs the line.
    pub fn set_broken(&self, line: usize, is_broken: bool) {
        self.lines[line]
            .is_broken
            .store(is_broken, Ordering::Relaxed);
    }

    pub fn drive(&self, line: usize, level: bool) {
        self.lines[line].level.store(level, Ordering::Relaxed);
    }

    pub fn state(&self, line: usize) -> u8 {
        self.lines[line].state.load(Ordering::Relaxed)
    }

    /// The number of reads of an input since the start.
    pub fn reads(&self, line: usize) -> u32 {
        self.lines[line].reads.load(Ordering::Relaxed)
    }

    /// The number of changes of the state since the start.
    pub fn changes(&self, line: usize) -> u8 {
        self.lines[line].changes.load(Ordering::Relaxed)
    }
}

impl Line {
    fn set(&self, state: u8) {
        self.state.store(state, Ordering::Relaxed);
        self.changes.fetch_add(1, Ordering::Relaxed);
    }
}

fn output(level: bool) -> u8 {
    if level { HIGH } else { LOW }
}

impl GpioController for Board {
    type Error = ErrorKind;
    type Input<'a> = Pin<'a>;
    type Output<'a> = Pin<'a>;

    fn capabilities(&self, _: LineId) -> Option<LineCapabilities> {
        Some(LineCapabilities {
            input: true,
            output: true,
            pull_up: true,
            pull_down: true,
            open_drain: true,
        })
    }

    fn request_input(&self, line: LineId, _: InputConfig) -> Result<Pin<'_>, ErrorKind> {
        let line = &self.lines[usize::from(line.offset())];
        line.set(INPUT);
        Ok(Pin(line))
    }

    fn request_output(&self, line: LineId, request: OutputConfig) -> Result<Pin<'_>, ErrorKind> {
        let line = &self.lines[usize::from(line.offset())];
        line.set(output(request.initial_state == PinState::High));
        Ok(Pin(line))
    }
}

pub struct Pin<'a>(&'a Line);

impl ErrorType for Pin<'_> {
    type Error = ErrorKind;
}

impl InputPin for Pin<'_> {
    fn is_high(&mut self) -> Result<bool, ErrorKind> {
        if self.0.is_broken.load(Ordering::Relaxed) {
            return Err(ErrorKind::Other);
        }
        let level = self.0.level.load(Ordering::Relaxed);
        self.0.reads.fetch_add(1, Ordering::Relaxed);
        Ok(level)
    }

    fn is_low(&mut self) -> Result<bool, ErrorKind> {
        self.is_high().map(|high| !high)
    }
}

/// The service does not use edge events.
impl EdgeInput for Pin<'_> {
    fn listen(&mut self, _: Edges) -> Result<(), ErrorKind> {
        Ok(())
    }

    fn poll_edge(&mut self, _: &mut Context<'_>) -> Poll<Result<PinState, ErrorKind>> {
        Poll::Pending
    }
}

impl OutputPin for Pin<'_> {
    fn set_low(&mut self) -> Result<(), ErrorKind> {
        self.0.set(LOW);
        Ok(())
    }

    fn set_high(&mut self) -> Result<(), ErrorKind> {
        self.0.set(HIGH);
        Ok(())
    }
}

impl StatefulOutputPin for Pin<'_> {
    fn is_set_high(&mut self) -> Result<bool, ErrorKind> {
        Ok(self.0.state.load(Ordering::Relaxed) == HIGH)
    }

    fn is_set_low(&mut self) -> Result<bool, ErrorKind> {
        self.is_set_high().map(|high| !high)
    }
}

impl Drop for Pin<'_> {
    fn drop(&mut self) {
        self.0.set(RELEASED);
    }
}

/// The simulated bus of Core, with the [`Fault`] of the board in the answers.
pub struct Sensors<const COUNT: usize> {
    pub board: &'static Board,
    pub bus: MockBus<COUNT>,
    /// The number of bytes that the program read since the reset.
    pub position: usize,
}

impl<const COUNT: usize> Bus for Sensors<COUNT> {
    fn reset(&mut self) -> Result<bool, Kind> {
        self.bus.reset()
    }

    fn read_bit(&mut self) -> Result<bool, Kind> {
        self.bus.read_bit()
    }

    fn write_bit(&mut self, bit: bool) -> Result<(), Kind> {
        self.bus.write_bit(bit)
    }

    fn match_rom(&mut self, rom: RomCode) -> Result<(), Kind> {
        self.position = 0;
        self.bus.match_rom(rom)
    }

    fn read_byte(&mut self) -> Result<u8, Kind> {
        const POWER_ON: [u8; 9] = [0x50, 0x05, 0x4b, 0x46, 0x7f, 0xff, 0x0c, 0x10, 0x1c];
        let byte = self.bus.read_byte()?;
        let position = self.position;
        self.position += 1;
        Ok(match *self.board.fault.lock().unwrap() {
            Fault::NoAnswer => 0xff,
            Fault::Damaged if position == 0 => byte ^ 1,
            Fault::NoSupply => POWER_ON[position],
            _ => byte,
        })
    }
}
