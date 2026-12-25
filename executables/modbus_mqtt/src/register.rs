//! Registers, their values and the groups that one request reads.

use std::{format, string::String, time::Duration};

/// The table of the device that holds a register.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Coil,
    Discrete,
    Input,
    Holding,
}

impl Kind {
    /// Whether an address of this table holds one bit, not 16.
    pub fn is_bit(self) -> bool {
        matches!(self, Self::Coil | Self::Discrete)
    }

    /// The most addresses in one request. An answer then has at most 249
    /// bytes, because the crate `rmodbus` refuses more than 255.
    fn maximum_count(self) -> u32 {
        if self.is_bit() { 1920 } else { 120 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Type {
    Bit,
    U16,
    I16,
    U32,
    I32,
    F32,
}

#[derive(Debug)]
pub struct Register {
    /// The last level of the topic, and a part of the unique identifier.
    pub name: String,
    pub label: String,
    pub kind: Kind,
    pub address: u16,
    pub value_type: Type,
    /// The device sends the low word of a 32-bit value first.
    pub low_word_first: bool,
    pub scale: f64,
    pub offset: f64,
    pub unit: String,
    /// The time between two reads.
    pub period: Duration,
}

impl Register {
    /// The number of addresses that the value uses.
    pub fn width(&self) -> u32 {
        match self.value_type {
            Type::U32 | Type::I32 | Type::F32 => 2,
            Type::Bit | Type::U16 | Type::I16 => 1,
        }
    }

    /// Takes the bits of the value from the answer for `group`.
    pub fn bits(&self, group: &Group, data: &[u8]) -> u32 {
        let position = usize::from(self.address - group.start);
        if self.value_type == Type::Bit {
            return u32::from(data[position / 8] >> (position % 8) & 1);
        }
        let word = |index| {
            let byte = 2 * (position + index);
            u32::from(u16::from_be_bytes([data[byte], data[byte + 1]]))
        };
        match (self.width(), self.low_word_first) {
            (1, _) => word(0),
            (_, false) => word(0) << 16 | word(1),
            (_, true) => word(1) << 16 | word(0),
        }
    }

    /// The payload for `bits`, with at most 6 digits after the decimal point.
    /// `None` when the device gives no finite number.
    pub fn text(&self, bits: u32) -> Option<String> {
        let number = match self.value_type {
            Type::Bit => return Some(if bits == 0 { "OFF" } else { "ON" }.into()),
            Type::U16 | Type::U32 => f64::from(bits),
            Type::I16 => f64::from(bits as u16 as i16),
            Type::I32 => f64::from(bits as i32),
            // The shortest decimal form: 230.1 and not 230.10000610351562.
            Type::F32 => format!("{}", f32::from_bits(bits)).parse().ok()?,
        };
        let number = number * self.scale + self.offset;
        if !number.is_finite() {
            return None;
        }
        let text = format!("{number:.6}");
        let text = text.trim_end_matches('0').trim_end_matches('.');
        Some(if text == "-0" { "0" } else { text }.into())
    }
}

/// Neighbouring addresses that one request reads.
#[derive(Debug, PartialEq, Eq)]
pub struct Group {
    pub kind: Kind,
    pub start: u16,
    pub count: u16,
}

impl Group {
    pub fn new(register: &Register) -> Self {
        Self {
            kind: register.kind,
            start: register.address,
            count: register.width() as u16,
        }
    }

    /// Adds `register` if it overlaps the group or follows it directly. A
    /// device can refuse a request with an address that it does not have, so
    /// a group never reads an address that the configuration does not name.
    /// Call it in the order of the addresses.
    pub fn add(&mut self, register: &Register) -> bool {
        let start = u32::from(self.start);
        let end = start + u32::from(self.count);
        let address = u32::from(register.address);
        let count = end.max(address + register.width()) - start;
        let fits =
            register.kind == self.kind && address <= end && count <= self.kind.maximum_count();
        if fits {
            self.count = count as u16;
        }
        fits
    }

    /// The number of data bytes in the answer.
    pub fn length(&self) -> usize {
        let count = usize::from(self.count);
        if self.kind.is_bit() {
            count.div_ceil(8)
        } else {
            2 * count
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn register(kind: Kind, address: u16, value_type: Type) -> Register {
        Register {
            name: "name".into(),
            label: "Label".into(),
            kind,
            address,
            value_type,
            low_word_first: false,
            scale: 1.0,
            offset: 0.0,
            unit: String::new(),
            period: Duration::from_secs(10),
        }
    }

    fn read(register: &Register, data: &[u8]) -> Option<String> {
        register.text(register.bits(&Group::new(register), data))
    }

    #[test]
    fn each_type_and_word_order_gives_its_value() {
        for (value_type, low_word_first, data, expected) in [
            (Type::U16, false, &[0xff, 0xfe][..], Some("65534")),
            (Type::I16, false, &[0xff, 0xfe], Some("-2")),
            (Type::U32, false, &[0xff, 0xff, 0, 1], Some("4294901761")),
            (Type::U32, true, &[0, 1, 0xff, 0xff], Some("4294901761")),
            (Type::I32, false, &[0xff, 0xff, 0xff, 0xfe], Some("-2")),
            (Type::I32, true, &[0xff, 0xfe, 0xff, 0xff], Some("-2")),
            (Type::F32, false, &[0x43, 0x66, 0x19, 0x9a], Some("230.1")),
            (Type::F32, true, &[0x19, 0x9a, 0x43, 0x66], Some("230.1")),
            (Type::F32, false, &[0x7f, 0xc0, 0, 0], None),
            (Type::F32, false, &[0xff, 0x80, 0, 0], None),
            (Type::F32, false, &[0x80, 0, 0, 0], Some("0")),
        ] {
            let mut register = register(Kind::Holding, 7, value_type);
            register.low_word_first = low_word_first;
            assert_eq!(read(&register, data).as_deref(), expected, "{value_type:?}");
        }
        let mut scaled = register(Kind::Input, 0, Type::I16);
        (scaled.scale, scaled.offset) = (0.1, -40.0);
        assert_eq!(read(&scaled, &2301_i16.to_be_bytes()).unwrap(), "190.1");
    }

    #[test]
    fn a_group_holds_neighbours_only() {
        let mut group = Group::new(&register(Kind::Holding, 10, Type::F32));
        assert!(group.add(&register(Kind::Holding, 11, Type::U16)));
        assert!(group.add(&register(Kind::Holding, 12, Type::U32)));
        assert!(!group.add(&register(Kind::Holding, 15, Type::U16)));
        assert!(!group.add(&register(Kind::Input, 14, Type::U16)));
        assert_eq!((group.start, group.count, group.length()), (10, 4, 8));
        let last = register(Kind::Holding, 12, Type::U32);
        assert_eq!(last.bits(&group, &[0, 0, 0, 0, 0, 1, 0, 2]), 0x1_0002);

        let mut bits = Group::new(&register(Kind::Coil, 3, Type::Bit));
        for address in 4..2000 {
            bits.add(&register(Kind::Coil, address, Type::Bit));
        }
        assert_eq!((bits.count, bits.length()), (1920, 240));
        let ninth = register(Kind::Coil, 12, Type::Bit);
        assert_eq!(ninth.text(ninth.bits(&bits, &[0, 2])).unwrap(), "ON");

        // The last addresses of the table do not overflow.
        let mut end = Group::new(&register(Kind::Input, 0xfffe, Type::U16));
        assert!(end.add(&register(Kind::Input, 0xffff, Type::U16)));
    }
}
