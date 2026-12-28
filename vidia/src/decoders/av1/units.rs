//! Open bitstream units, section 5.3 of the specification of AV1.

// OBU types, AV1 specification, section 6.2.2
pub(super) const SEQUENCE_HEADER: u8 = 1;
pub(super) const FRAME_HEADER: u8 = 3;
pub(super) const TILE_GROUP: u8 = 4;
pub(super) const FRAME: u8 = 6;
pub(super) const REPEATED_FRAME_HEADER: u8 = 7;

/// The open bitstream units of a packet with their payloads, up to the first broken one.
pub(super) struct Units<'a> {
    rest: &'a [u8],
}

impl<'a> Units<'a> {
    pub(super) const fn new(data: &'a [u8]) -> Self {
        Self { rest: data }
    }

    /// What is left of the packet.
    pub(super) const fn rest(&self) -> &'a [u8] {
        self.rest
    }
}

impl<'a> Iterator for Units<'a> {
    type Item = (Unit, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let unit = Unit::first(self.rest)?;
        let payload = self.rest.get(unit.payload..unit.end)?;
        self.rest = self.rest.get(unit.end..)?;
        Some((unit, payload))
    }
}

/// Where the parts of an open bitstream unit are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unit {
    pub kind: u8,
    /// Without it the unit reaches to the end of the data.
    pub has_size: bool,
    /// Bytes of the header, the size left out.
    pub header: usize,
    pub payload: usize,
    pub end: usize,
}

impl Unit {
    pub const HAS_SIZE: u8 = 1 << 1;

    /// The unit that the data begins with, `None` if it is broken.
    pub fn first(data: &[u8]) -> Option<Self> {
        const EXTENSION: u8 = 1 << 2;
        let flags = *data.first()?;
        let header = if flags & EXTENSION != 0 { 2 } else { 1 };
        let rest = data.get(header..)?;
        let has_size = flags & Self::HAS_SIZE != 0;
        let (digits, size) = if has_size { read_leb128(rest)? } else { (0, rest.len()) };
        let payload = header + digits;
        let end = payload.checked_add(size).filter(|&end| end <= data.len())?;
        Some(Self {
            kind: flags >> 3 & 0xF,
            has_size,
            header,
            payload,
            end,
        })
    }
}

/// Bytes that a number with seven bits in each byte takes, and the number.
pub fn read_leb128(data: &[u8]) -> Option<(usize, usize)> {
    const MAX_BYTES: usize = 8;
    let length = data.iter().take(MAX_BYTES).position(|byte| byte & 0x80 == 0)? + 1;
    let digits = data.get(..length)?;
    let number = digits
        .iter()
        .rev()
        .fold(0_u64, |number, digit| number << 7 | u64::from(digit & 0x7F));
    Some((length, usize::try_from(number).ok()?))
}
