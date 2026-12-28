//! The one-wire buses `/devices/one_wire/<name>`. Each operation opens the bus
//! and closes it again, so that several sensors and programs can share it.

use crate::node::open;
use device::one_wire::{
    ABI_VERSION, MAX_SEARCH_RESULTS, SEARCH, SELECT_ROM, SearchInputAbi, SelectRomAbi,
};
use sensor_node::sensor::{self, Address, CONVERT, FAMILY, READ_SCRATCHPAD};
use std::{
    fs::File,
    io::{self, ErrorKind, Read, Write},
};
use wasm::control;

fn explain(error: &io::Error) -> String {
    match error.kind() {
        ErrorKind::NotConnected => "no sensor answers on the bus".into(),
        _ => error.to_string(),
    }
}

fn open_bus(name: &str) -> Result<File, String> {
    open(&format!("/devices/one_wire/{name}")).map_err(|error| match error.kind() {
        ErrorKind::NotFound => format!("this board has no bus {name}"),
        ErrorKind::ResourceBusy => "another program uses the bus".into(),
        _ => error.to_string(),
    })
}

/// The address of the only sensor of the bus. With several ones, the error
/// shows their addresses for the configuration.
pub fn find(bus: &str) -> Result<Address, String> {
    let request = SearchInputAbi {
        version: ABI_VERSION,
        capacity: MAX_SEARCH_RESULTS as u8,
        ..Default::default()
    };
    let file = open_bus(bus)?;
    let result = control(&file, SEARCH, request).map_err(|error| explain(&error))?;
    let count = usize::from(result.count).min(MAX_SEARCH_RESULTS);
    let is_sensor = |address: &&Address| address[0] == FAMILY;
    let mut sensors = result.roms[..count].iter().filter(is_sensor);
    match (sensors.next(), sensors.next()) {
        (None, _) => Err("the bus has no DS18B20 sensor".into()),
        (Some(address), None) => Ok(*address),
        (Some(first), Some(second)) => {
            let mut problem = String::from("the bus has several sensors, add an address: ");
            problem.push_str(&sensor::address_text(first));
            for address in core::iter::once(second).chain(sensors) {
                problem.push_str(", ");
                problem.push_str(&sensor::address_text(address));
            }
            Err(problem)
        }
    }
}

/// Selects a sensor and sends a command to it.
fn command(bus: &str, address: &Address, command: u8) -> Result<File, String> {
    let request = SelectRomAbi {
        version: ABI_VERSION,
        reserved: 0,
        rom: *address,
    };
    let mut file = open_bus(bus)?;
    control(&file, SELECT_ROM, request)
        .and_then(|_| file.write_all(&[command]))
        .map_err(|error| explain(&error))?;
    Ok(file)
}

/// Starts a measurement. The sensor needs [`sensor::CONVERSION_TIME`].
pub fn start(bus: &str, address: &Address) -> Result<(), String> {
    command(bus, address, CONVERT).map(drop)
}

/// The result of the last measurement, in tenths of a degree.
pub fn read(bus: &str, address: &Address) -> Result<i16, String> {
    let mut file = command(bus, address, READ_SCRATCHPAD)?;
    let mut scratchpad = [0; 9];
    file.read_exact(&mut scratchpad)
        .map_err(|error| explain(&error))?;
    Ok(sensor::temperature(&scratchpad)?)
}
