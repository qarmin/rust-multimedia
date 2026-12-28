//! Changes of the quantizer between macroblocks, and what the modified quantization of annex T makes of them.

use crate::decoders::common::blocks::bits::BitReader;

const LARGEST: i32 = 31;

/// Reads how a macroblock changes the quantizer and tells the new one.
pub(super) fn read_change(bits: &mut BitReader<'_>, old: i32, is_modified: bool) -> Result<i32, &'static str> {
    if !is_modified {
        let change = [-1, -2, 1, 2][bits.read(2) as usize];
        return Ok((old + change).clamp(1, LARGEST));
    }
    if bits.flag() {
        return Ok(old + small_step(old, bits.flag()));
    }
    match bits.read(5) as i32 {
        0 => Err("quantizer of a macroblock"),
        new => Ok(new),
    }
}

/// Table T.1.
const fn small_step(old: i32, is_second: bool) -> i32 {
    match (old, is_second) {
        (2..=10, false) => -1,
        (11..=20, false) => -2,
        (21.., false) => -3,
        (..=10 | 30, true) => 1,
        (..=1, false) | (11..=20 | 29, true) => 2,
        (21..=28, true) => 3,
        (31.., true) => -5,
    }
}

/// Table T.2: that of the chroma blocks for one of luma.
pub(super) const fn of_chroma(luma: i32) -> i32 {
    match luma {
        ..=6 => luma,
        7..=9 => luma - 1,
        10..=11 => 9,
        12..=13 => 10,
        14..=15 => 11,
        16..=18 => 12,
        19..=21 => 13,
        22..=26 => 14,
        _ => 15,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_change_stays_in_the_range() {
        for old in 1..=LARGEST {
            for data in [0b1000_0000, 0b1100_0000] {
                let new = read_change(&mut BitReader::new(&[data]), old, true).unwrap();
                assert!((1..=LARGEST).contains(&new) && new != old);
            }
            assert!((1..=old).contains(&of_chroma(old)));
        }
    }

    #[test]
    fn modified_changes_may_name_the_quantizer() {
        let read = |data: u8, old| read_change(&mut BitReader::new(&[data]), old, true);
        // both examples of the standard
        assert_eq!(read(0b1100_0000, 29), Ok(31));
        assert_eq!(read(0b0011_1100, 3), Ok(15));
        read(0, 3).unwrap_err();
        assert_eq!(read_change(&mut BitReader::new(&[0b0100_0000]), 2, false), Ok(1));
    }
}
