//! Bits, codes and units of H.264 and HEVC, for the headers that an encoder writes itself.

const EMULATION_BYTE: u8 = 3;
/// Zeros that no byte up to [`EMULATION_BYTE`] may follow.
const MOST_ZEROS: usize = 2;
const START_CODE: [u8; 3] = [0, 0, 1];

#[derive(Debug, Clone, Default)]
pub(crate) struct BitWriter {
    bytes: Vec<u8>,
    /// Bits of the last byte in use, 0 when it is full.
    used: u32,
}

impl BitWriter {
    pub(crate) fn put(&mut self, value: impl Into<u32>, length: u32) {
        let value = value.into();
        for place in (0..length).rev() {
            if self.used == 0 {
                self.bytes.push(0);
            }
            let bit = ((value >> place) & 1) as u8;
            if let Some(last) = self.bytes.last_mut() {
                *last |= bit << (7 - self.used);
            }
            self.used = (self.used + 1) % 8;
        }
    }

    pub(crate) fn flag(&mut self, value: bool) {
        self.put(value, 1);
    }

    /// An Exp-Golomb code. No header has values near the end of the range.
    pub(crate) fn ue(&mut self, value: u32) {
        let shifted = value.saturating_add(1);
        let length = shifted.bit_width();
        self.put(0_u32, length - 1);
        self.put(shifted, length);
    }

    pub(crate) fn se(&mut self, value: i32) {
        self.ue(value.unsigned_abs() * 2 - u32::from(value > 0));
    }

    /// Ends a unit with the stop bit.
    pub(crate) fn finish(mut self) -> Vec<u8> {
        self.flag(true);
        self.bytes
    }
}

/// A unit without start code: its header and the content, protected from looking like a start code.
pub(crate) fn unit(header: &[u8], content: &[u8]) -> Vec<u8> {
    let mut unit = header.to_vec();
    let mut zeros = 0;
    for &byte in content {
        if zeros >= MOST_ZEROS && byte <= EMULATION_BYTE {
            unit.push(EMULATION_BYTE);
            zeros = 0;
        }
        unit.push(byte);
        zeros = if byte == 0 { zeros + 1 } else { 0 };
    }
    unit
}

/// The bytes of a unit without those that protect it.
pub(crate) fn without_emulation(unit: &[u8]) -> Vec<u8> {
    let mut plain = Vec::with_capacity(unit.len());
    let mut zeros = 0;
    for &byte in unit {
        if zeros >= MOST_ZEROS && byte == EMULATION_BYTE {
            zeros = 0;
            continue;
        }
        plain.push(byte);
        zeros = if byte == 0 { zeros + 1 } else { 0 };
    }
    plain
}

pub(crate) fn with_start_code(unit: &[u8]) -> Vec<u8> {
    [[0].as_slice(), &START_CODE, unit].concat()
}

/// The units between start codes, without the zeros behind them.
pub(crate) fn units(stream: &[u8]) -> Vec<&[u8]> {
    let starts: Vec<usize> = stream
        .windows(START_CODE.len())
        .enumerate()
        .filter(|(_, bytes)| *bytes == START_CODE)
        .map(|(at, _)| at + START_CODE.len())
        .collect();
    let ends = starts.iter().skip(1).map(|next| next - START_CODE.len());
    starts
        .iter()
        .zip(ends.chain([stream.len()]))
        .filter_map(|(&start, end)| {
            let unit = stream.get(start..end)?;
            let last = unit.iter().rposition(|&byte| byte != 0)?;
            unit.get(..=last)
        })
        .collect()
}

/// Appends a unit as MP4 and Matroska hold it.
pub(crate) fn push_with_length(out: &mut Vec<u8>, unit: &[u8]) {
    out.extend_from_slice(&(unit.len() as u32).to_be_bytes());
    out.extend_from_slice(unit);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes() {
        let mut bits = BitWriter::default();
        bits.ue(0);
        bits.ue(1);
        bits.ue(2);
        bits.se(-1);
        bits.se(1);
        assert_eq!(bits.finish(), [0xA6, 0xD4]);
        let mut whole = BitWriter::default();
        whole.put(0x1234_u32, 16);
        assert_eq!(whole.finish(), [0x12, 0x34, 0x80]);
    }

    #[test]
    fn units_are_protected_and_found_again() {
        let protected = unit(&[0x65], &[0, 0, 1, 0, 0, 0]);
        assert_eq!(protected, [0x65, 0, 0, 3, 1, 0, 0, 3, 0]);
        assert_eq!(without_emulation(&protected), [0x65, 0, 0, 1, 0, 0, 0]);
        let stream = [
            with_start_code(&[0x67, 1]),
            vec![0, 0, 1, 0x41, 2, 0, 0],
            with_start_code(&[0x68]),
        ]
        .concat();
        assert_eq!(units(&stream), [[0x67, 1].as_slice(), &[0x41, 2], &[0x68]]);
        assert!(units(&[1, 2, 3]).is_empty());
        let mut stored = Vec::new();
        push_with_length(&mut stored, &[7, 8]);
        assert_eq!(stored, [0, 0, 0, 2, 7, 8]);
    }
}
