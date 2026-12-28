//! The GPIO lines `/devices/gpio/<name>`. The system releases a line when its
//! file closes, also after a crash of this program.

use crate::node::open;
use device::gpio::{
    ABI_VERSION, CONFIGURE, CapabilitiesAbi, ConfigureAbi, GET_CAPABILITIES, VersionAbi,
};
use sensor_node::configuration::Pull;
use std::{
    fs::File,
    io::{self, ErrorKind, Read, Write},
};
use wasm::control;

/// Opens a line and checks that it can do what `is_possible` asks. This does
/// not change the line.
fn open_line(
    name: &str,
    is_possible: impl FnOnce(&CapabilitiesAbi) -> Result<(), &'static str>,
) -> Result<File, String> {
    let file = open(&format!("/devices/gpio/{name}")).map_err(|error| match error.kind() {
        ErrorKind::NotFound => "this board has no such line".into(),
        ErrorKind::ResourceBusy => "another program uses the line".into(),
        _ => error.to_string(),
    })?;
    let version = VersionAbi {
        version: ABI_VERSION,
        reserved: 0,
    };
    let capabilities =
        control(&file, GET_CAPABILITIES, version).map_err(|error| error.to_string())?;
    is_possible(&capabilities)?;
    Ok(file)
}

fn check(is_possible: u8, problem: &'static str) -> Result<(), &'static str> {
    if is_possible != 0 {
        Ok(())
    } else {
        Err(problem)
    }
}

pub fn open_input(name: &str, pull: Pull) -> Result<File, String> {
    open_line(name, |line| {
        check(line.input, "the line cannot be an input")?;
        match pull {
            Pull::None => Ok(()),
            Pull::Up => check(line.pull_up, "the line has no pull-up resistor"),
            Pull::Down => check(line.pull_down, "the line has no pull-down resistor"),
        }
    })
}

pub fn open_output(name: &str) -> Result<File, String> {
    open_line(name, |line| {
        check(line.output, "the line cannot be an output")
    })
}

pub fn configure_input(file: &File, pull: Pull) -> io::Result<()> {
    let request = ConfigureAbi {
        version: ABI_VERSION,
        pull: pull as u8,
        ..Default::default()
    };
    control(file, CONFIGURE, request).map(drop)
}

/// Drives the line. It has `level` from the start.
pub fn configure_output(file: &File, level: bool) -> io::Result<()> {
    let request = ConfigureAbi {
        version: ABI_VERSION,
        direction: 1,
        initial_level: u8::from(level),
        ..Default::default()
    };
    control(file, CONFIGURE, request).map(drop)
}

pub fn level(mut file: &File) -> io::Result<bool> {
    let mut level = [0];
    file.read_exact(&mut level)?;
    Ok(level[0] != 0)
}

pub fn set_level(mut file: &File, level: bool) -> io::Result<()> {
    file.write_all(&[u8::from(level)])
}
