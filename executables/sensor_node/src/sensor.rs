//! The addresses and the answers of the DS18B20 temperature sensor.
//!
//! No crate of crates.io fits: each one drives the bus with a GPIO pin, but a
//! guest uses the one-wire node of Xila. The checksum comes from `one-wire-bus`.

use one_wire_bus::crc::crc8;
use std::{format, string::String, time::Duration};

/// The first byte of the address of each DS18B20.
pub const FAMILY: u8 = 0x28;
/// Starts a measurement.
pub const CONVERT: u8 = 0x44;
/// Asks for the 9 bytes of the scratchpad.
pub const READ_SCRATCHPAD: u8 = 0xbe;
/// The longest measurement takes 750 ms.
pub const CONVERSION_TIME: Duration = Duration::from_millis(800);

/// The family, six bytes of the serial number and the checksum, in the order of
/// the wire.
pub type Address = [u8; 8];

/// Reads an address of 16 hexadecimal digits.
pub fn address(text: &str) -> Option<Address> {
    let mut address = [0; 8];
    if text.len() != 16 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    for (byte, digits) in address.iter_mut().zip(text.as_bytes().as_chunks::<2>().0) {
        let digits = core::str::from_utf8(digits).ok()?;
        *byte = u8::from_str_radix(digits, 16).ok()?;
    }
    (address[0] == FAMILY && crc8(&address) == 0).then_some(address)
}

pub fn address_text(address: &Address) -> String {
    address.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The temperature of a scratchpad, in tenths of a degree Celsius.
pub fn temperature(scratchpad: &[u8; 9]) -> Result<i16, &'static str> {
    if *scratchpad == [0xff; 9] {
        return Err("the sensor does not answer");
    }
    // These five bits are always one. A bus with a short circuit gives zeros,
    // which have a valid checksum.
    if crc8(scratchpad) != 0 || scratchpad[4] & 0x1f != 0x1f {
        return Err("the answer of the sensor is damaged: check the wires");
    }
    let sixteenths = i16::from_le_bytes([scratchpad[0], scratchpad[1]]);
    // The sensor has this value, 85 degrees, until its first measurement.
    if sixteenths == 85 * 16 {
        return Err("the sensor did not measure: check its supply");
    }
    let tenths = (i32::from(sixteenths) * 10 + 8).div_euclid(16);
    Ok(tenths as i16)
}

/// Writes tenths of a degree as a decimal number.
pub fn text(tenths: i16) -> String {
    let sign = if tenths < 0 { "-" } else { "" };
    let tenths = tenths.unsigned_abs();
    format!("{sign}{}.{}", tenths / 10, tenths % 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratchpad(sixteenths: i16, configuration: u8) -> [u8; 9] {
        let [low, high] = sixteenths.to_le_bytes();
        let mut bytes = [low, high, 75, 70, configuration, 0xff, 0x0c, 0x10, 0];
        bytes[8] = crc8(&bytes[..8]);
        bytes
    }

    /// The values of the table of the data sheet.
    #[test]
    fn a_scratchpad_gives_the_temperature() {
        for (sixteenths, expected) in [
            (0x07d0, "125.0"),
            (0x0191, "25.1"),
            (0x00a2, "10.1"),
            (0x0008, "0.5"),
            (0x0000, "0.0"),
            (-0x0008, "-0.5"),
            (-0x00a2, "-10.1"),
            (-0x0370, "-55.0"),
        ] {
            let tenths = temperature(&scratchpad(sixteenths, 0x7f)).unwrap();
            assert_eq!(text(tenths), expected);
        }
    }

    #[test]
    fn a_wrong_answer_gives_no_temperature() {
        let mut damaged = scratchpad(0x0191, 0x7f);
        damaged[0] ^= 1;
        for (bytes, expected) in [
            ([0xff; 9], "does not answer"),
            ([0; 9], "damaged"),
            (damaged, "damaged"),
            (scratchpad(0x0550, 0x7f), "did not measure"),
        ] {
            assert!(temperature(&bytes).unwrap_err().contains(expected));
        }
    }

    #[test]
    fn an_address_has_a_family_and_a_checksum() {
        let mut expected = [0x28, 0xff, 0x64, 0x1e, 0x0f, 0x3c, 0x1a, 0];
        expected[7] = crc8(&expected[..7]);
        let written = address_text(&expected);
        assert_eq!(address(&written), Some(expected));
        assert_eq!(address(&written.to_uppercase()), Some(expected));
        let mut other_family = [0x10, 1, 2, 3, 4, 5, 6, 0];
        other_family[7] = crc8(&other_family[..7]);
        for wrong in [
            "",
            "28",
            "28ff641e0f3c1a+1",
            "28ff641e0f3c1a00",
            "28ff641e0f3c1é",
            &address_text(&other_family),
        ] {
            assert_eq!(address(wrong), None, "{wrong}");
        }
    }
}
