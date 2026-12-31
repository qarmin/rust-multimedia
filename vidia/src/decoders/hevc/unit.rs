//! NAL units, ITU-T H.265 clause 7.3.1, and the values with a variable length in them.

use crate::decoders::{
    common::bit_reader::BitReader,
    hevc::fault::{Fault, Outcome},
};

/// NAL unit types with a meaning of their own, table 7-1.
pub mod kind {
    pub const RADL_N: u8 = 6;
    pub const RASL_N: u8 = 8;
    pub const RASL_R: u8 = 9;
    /// The even types up to this one are not referred to by pictures of their own temporal layer.
    pub const LAST_SUBLAYER_NON_REFERENCE: u8 = 14;
    pub const BLA_W_LP: u8 = 16;
    pub const BLA_N_LP: u8 = 18;
    pub const IDR_W_RADL: u8 = 19;
    pub const IDR_N_LP: u8 = 20;
    pub const CRA: u8 = 21;
    pub const LAST_RANDOM_ACCESS: u8 = 23;
    pub const VPS: u8 = 32;
    pub const SPS: u8 = 33;
    pub const PPS: u8 = 34;
    pub const DELIMITER: u8 = 35;
    pub const END_OF_SEQUENCE: u8 = 36;
    pub const END_OF_STREAM: u8 = 37;
    pub const SUFFIX_SEI: u8 = 40;
}

pub const HEADER_BYTES: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnitHeader {
    pub kind: u8,
    /// Views, spatial layers and alpha planes have numbers above 0.
    pub layer: u8,
    pub temporal_layer: u8,
}

impl UnitHeader {
    pub fn parse(unit: &[u8]) -> Option<Self> {
        let &[first, second, ..] = unit else {
            return None;
        };
        let is_valid = first & 0x80 == 0 && second & 7 != 0;
        is_valid.then(|| Self {
            kind: first >> 1,
            layer: (first & 1) << 5 | second >> 3,
            temporal_layer: (second & 7) - 1,
        })
    }

    /// Pictures from which decoding can start.
    pub const fn is_random_access(self) -> bool {
        self.kind >= kind::BLA_W_LP && self.kind <= kind::LAST_RANDOM_ACCESS
    }

    pub const fn is_idr(self) -> bool {
        matches!(self.kind, kind::IDR_W_RADL | kind::IDR_N_LP)
    }

    pub const fn is_bla(self) -> bool {
        self.kind >= kind::BLA_W_LP && self.kind <= kind::BLA_N_LP
    }

    /// Leading pictures that refer to pictures in front of the random access picture.
    pub const fn is_skipped_leading(self) -> bool {
        matches!(self.kind, kind::RASL_N | kind::RASL_R)
    }

    pub const fn is_slice(self) -> bool {
        self.kind <= kind::RASL_R || self.is_random_access()
    }

    pub const fn is_leading(self) -> bool {
        self.kind >= kind::RADL_N && self.kind <= kind::RASL_R
    }

    pub const fn is_sublayer_non_reference(self) -> bool {
        self.kind <= kind::LAST_SUBLAYER_NON_REFERENCE && self.kind.is_multiple_of(2)
    }
}

/// The payload of a unit without its header and without the bytes that keep start codes out of it.
pub fn payload(unit: &[u8]) -> Vec<u8> {
    payload_and_preventions(unit).0
}

/// The [`payload`] and the places in it where a byte was taken out.
pub fn payload_and_preventions(unit: &[u8]) -> (Vec<u8>, Vec<usize>) {
    let mut rest = unit.get(HEADER_BYTES..).unwrap_or_default();
    let mut result = Vec::with_capacity(rest.len());
    let mut preventions = Vec::new();
    while let Some(place) = find_prevention(rest) {
        let (head, tail) = rest.split_at(place);
        result.extend_from_slice(head);
        preventions.push(result.len());
        rest = &tail[1..];
    }
    result.extend_from_slice(rest);
    (result, preventions)
}

/// Where a part of the coded blocks ends in the payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartEnd {
    /// The length in the header counts the bytes that keep start codes out, clause 7.4.7.1.
    exact: usize,
    /// The same without them, as an encoder may count by mistake.
    lenient: usize,
}

impl PartEnd {
    pub const fn is_at(self, position: usize) -> bool {
        position == self.exact || position == self.lenient
    }
}

/// Ends of the parts that begin at `start` and have these lengths.
pub fn part_ends(start: usize, lengths: &[u32], preventions: &[usize]) -> Vec<PartEnd> {
    let mut passed = preventions.partition_point(|&place| place < start);
    let mut end = PartEnd {
        exact: start + passed,
        lenient: start,
    };
    let next = |&length: &u32| {
        end.exact = end.exact.saturating_add(length as usize);
        end.lenient = end.lenient.saturating_add(length as usize);
        while preventions.get(passed).is_some_and(|place| place + passed < end.exact) {
            passed += 1;
        }
        PartEnd {
            exact: end.exact - passed,
            ..end
        }
    };
    lengths.iter().map(next).collect()
}

/// Position of the 3 in the first `00 00 03`. The search starts anew behind it, so the zeros in front never count twice.
fn find_prevention(data: &[u8]) -> Option<usize> {
    let mut position = 2;
    while let Some(&byte) = data.get(position) {
        match byte {
            0 => position += 1,
            3 if data[position - 1] == 0 && data[position - 2] == 0 => return Some(position),
            _ => position += 3,
        }
    }
    None
}

/// Reads the fields of headers. An error of the reader itself comes from [`Self::finish`].
pub struct Fields<'a> {
    bits: BitReader<'a>,
}

impl<'a> Fields<'a> {
    const LONGEST_PREFIX: u32 = 32;

    pub const fn new(data: &'a [u8]) -> Self {
        Self {
            bits: BitReader::new(data),
        }
    }

    pub fn flag(&mut self) -> bool {
        self.bits.flag()
    }

    /// Up to 32 bits.
    pub fn bits(&mut self, count: u32) -> u32 {
        if count == 0 { 0 } else { self.bits.read(count) }
    }

    pub const fn skip(&mut self, count: u32) {
        self.bits.skip(count);
    }

    /// `ue(v)`, clause 9.2.
    pub fn unsigned(&mut self) -> Outcome<u32> {
        let zeros = self.bits.peek(Self::LONGEST_PREFIX).leading_zeros();
        if zeros >= Self::LONGEST_PREFIX {
            return Err(self.fault("HEVC number without an end"));
        }
        self.bits.skip(zeros + 1);
        let suffix = self.bits(zeros);
        Ok((1_u32 << zeros) - 1 + suffix)
    }

    /// `ue(v)` with the highest allowed value.
    pub fn up_to(&mut self, highest: u32, what: &'static str) -> Outcome<u32> {
        let value = self.unsigned()?;
        if value <= highest {
            Ok(value)
        } else {
            Err(self.fault(what))
        }
    }

    /// `se(v)`
    pub fn signed(&mut self) -> Outcome<i32> {
        let value = self.unsigned()?;
        let magnitude = i64::from(value.div_ceil(2));
        let signed = if value % 2 == 1 { magnitude } else { -magnitude };
        i32::try_from(signed).map_err(|_| self.fault("HEVC number out of range"))
    }

    pub fn between(&mut self, lowest: i32, highest: i32, what: &'static str) -> Outcome<i32> {
        let value = self.signed()?;
        if (lowest..=highest).contains(&value) {
            Ok(value)
        } else {
            Err(self.fault(what))
        }
    }

    /// Behind the end of the data everything reads as zero, so a strange value there means missing data.
    fn fault(&self, what: &'static str) -> Fault {
        if self.bits.remaining() < 32 && self.bits.is_rest_zero() {
            Fault::Truncated
        } else {
            Fault::Invalid(what)
        }
    }

    /// In bits.
    pub const fn position(&self) -> usize {
        self.bits.position()
    }

    pub fn finish(&self) -> Outcome<()> {
        if self.bits.is_overread() {
            Err(Fault::Truncated)
        } else {
            Ok(())
        }
    }

    /// Skips `byte_alignment()` and tells the byte behind it.
    pub fn align(&mut self) -> Outcome<usize> {
        let has_one = self.bits.flag();
        self.finish()?;
        let rest = (8 - self.bits.position() % 8) % 8;
        if !has_one || self.bits(rest as u32) != 0 {
            return Err(Fault::Invalid("HEVC slice header without its end"));
        }
        Ok(self.bits.position() / 8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_prevention_bytes() {
        let unit = [0x42, 1, 0, 0, 3, 1, 0, 0, 3, 0, 0, 3, 3, 0, 3];
        assert_eq!(payload(&unit), [0, 0, 1, 0, 0, 0, 0, 3, 0, 3]);
    }

    #[test]
    fn lengths_of_parts_count_prevention_bytes() {
        let unit = [0x42, 1, 9, 5, 0, 0, 3, 1, 7, 0, 0, 3, 2, 8, 6];
        let (payload, preventions) = payload_and_preventions(&unit);
        assert_eq!(payload, [9, 5, 0, 0, 1, 7, 0, 0, 2, 8, 6]);
        let ends = part_ends(1, &[5, 5, 1], &preventions);
        for (end, position) in ends.iter().zip([5, 9, 10]) {
            assert!(end.is_at(position) && !end.is_at(position - 1), "{end:?}");
        }
        assert!(ends[0].is_at(6), "counted without them");
    }

    #[test]
    fn numbers_of_variable_length() {
        // 1, 010, 011, 00100, 00101
        let mut fields = Fields::new(&[0b1010_0110, 0b0100_0010, 0b1000_0000]);
        assert_eq!(
            [
                fields.unsigned(),
                fields.unsigned(),
                fields.unsigned(),
                fields.unsigned()
            ],
            [Ok(0), Ok(1), Ok(2), Ok(3)]
        );
        assert_eq!(fields.signed(), Ok(-2));
        assert_eq!(fields.unsigned(), Err(Fault::Truncated));
    }

    #[test]
    fn header_of_a_unit() {
        let header = UnitHeader::parse(&[0x42, 0x01]).expect("valid");
        assert_eq!((header.kind, header.layer, header.temporal_layer), (kind::SPS, 0, 0));
        assert_eq!(UnitHeader::parse(&[0x42, 0]), None);
        assert_eq!(UnitHeader::parse(&[0xC2, 1]), None);
    }
}
