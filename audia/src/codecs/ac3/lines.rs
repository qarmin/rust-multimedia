//! Reads the values of single lines, in the usual form and in that of the adaptive hybrid transform.
#![expect(
    clippy::indexing_slicing,
    reason = "lines are below 256, quantizers and codes fit their tables"
)]

use core::f32::consts::{PI, SQRT_2};

use super::{Fault, allocation::LINES, header::MOST_BLOCKS, tables::REMAPPING, vectors};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::{bits::BitReader, lazy::LazyLock};

/// Largest exponent.
pub(super) const MOST_SHIFT: u8 = 24;
const WRONG_CODE: Fault = Fault::Damaged("a value has a code that does not exist");

/// Powers of 1/2 for all exponents.
pub(super) const SCALES: [f32; MOST_SHIFT as usize + 1] = {
    let mut scales = [1.0; MOST_SHIFT as usize + 1];
    let mut shift = 1;
    while shift < scales.len() {
        scales[shift] = scales[shift - 1] / 2.0;
        shift += 1;
    }
    scales
};

/// Values that were read together with the last one, the next one at the end.
#[derive(Debug, Default)]
struct Shared {
    values: [f32; 2],
    left: usize,
}

impl Shared {
    /// `levels` steps from -1 to 1, `count` of them in a code of `bits`.
    fn next(&mut self, reader: &mut BitReader<'_>, levels: u32, count: usize, bits: u32) -> Result<f32, Fault> {
        if self.left > 0 {
            self.left -= 1;
            return Ok(self.values[self.left]);
        }
        let mut code = reader.bits(bits) as u32;
        for value in &mut self.values[..count - 1] {
            *value = symmetric(code % levels, levels);
            code /= levels;
        }
        if code >= levels {
            return Err(WRONG_CODE);
        }
        self.left = count - 1;
        Ok(symmetric(code, levels))
    }
}

fn symmetric(code: u32, levels: u32) -> f32 {
    (2 * code as i32 - (levels as i32 - 1)) as f32 / levels as f32
}

/// Coarse values, of which several share a code, even those of different channels of a block.
#[derive(Debug, Default)]
pub(super) struct Codes {
    three: Shared,
    five: Shared,
    eleven: Shared,
}

impl Codes {
    pub(super) fn value(&mut self, reader: &mut BitReader<'_>, quantizer: u8) -> Result<f32, Fault> {
        const FIRST_PLAIN: u8 = 6;
        const PLAIN_BITS: [u32; 10] = [5, 6, 7, 8, 9, 10, 11, 12, 14, 16];
        let mut single = |bits: u32, levels: u32| {
            let code = reader.bits(bits) as u32;
            (code < levels).then(|| symmetric(code, levels)).ok_or(WRONG_CODE)
        };
        match quantizer {
            0 => Ok(0.0),
            1 => self.three.next(reader, 3, 3, 5),
            2 => self.five.next(reader, 5, 3, 7),
            3 => single(3, 7),
            4 => self.eleven.next(reader, 11, 2, 7),
            5 => single(4, 15),
            _ => {
                let bits = PLAIN_BITS[usize::from(quantizer - FIRST_PLAIN)];
                Ok(fraction(reader, bits))
            }
        }
    }
}

/// A number from -1 to 1 in two's complement.
fn fraction(reader: &mut BitReader<'_>, bits: u32) -> f32 {
    reader.signed_bits(bits) as f32 / (1_u32 << (bits - 1)) as f32
}

/// Values of each line in all blocks of a frame.
pub(super) type Hybrid = [[f32; MOST_BLOCKS]; LINES];

/// First quantizer whose values have a gain.
const FIRST_SCALAR: u8 = 8;
const LAST_QUANTIZER: usize = 19;

/// Reads the lines of a channel for all blocks and undoes the second transform.
pub(super) fn read_hybrid(
    reader: &mut BitReader<'_>,
    quantizers: &[u8; LINES],
    lines: core::ops::Range<usize>,
    out: &mut Hybrid,
) -> Result<(), Fault> {
    let kind = reader.bits(2);
    // Higher quantizers have no gain.
    let end = if kind < 2 { 12 } else { 17 };
    let has_gain = |line: &usize| kind > 0 && (FIRST_SCALAR..end).contains(&quantizers[*line]);
    let mut gains = [0_u8; LINES];
    let mut with_gain = lines.clone().filter(has_gain);
    match kind {
        0 => {}
        1 | 2 => with_gain.for_each(|line| gains[line] = u8::from(reader.bit()) * kind as u8),
        _ => {
            while let Some(first) = with_gain.next() {
                let code = reader.bits(5) as u8;
                if code >= 27 {
                    return Err(WRONG_CODE);
                }
                gains[first] = code / 9;
                for part in [code / 3 % 3, code % 3] {
                    if let Some(line) = with_gain.next() {
                        gains[line] = part;
                    }
                }
            }
        }
    }
    for line in lines {
        let quantizer = quantizers[line];
        out[line] = match quantizer {
            0 => [0.0; MOST_BLOCKS],
            1..FIRST_SCALAR => transform(vector(reader, quantizer)),
            _ => {
                let mut values = [0.0; MOST_BLOCKS];
                for value in &mut values {
                    *value = scalar(reader, quantizer, gains[line]);
                }
                transform(values)
            }
        };
    }
    Ok(())
}

fn vector(reader: &mut BitReader<'_>, quantizer: u8) -> [f32; MOST_BLOCKS] {
    const TABLES: [(u32, &[[i16; MOST_BLOCKS]]); 7] = [
        (2, &vectors::VECTORS_1),
        (3, &vectors::VECTORS_2),
        (4, &vectors::VECTORS_3),
        (5, &vectors::VECTORS_4),
        (7, &vectors::VECTORS_5),
        (8, &vectors::VECTORS_6),
        (9, &vectors::VECTORS_7),
    ];
    let (bits, table) = TABLES[usize::from(quantizer - 1)];
    table[reader.bits(bits) as usize].map(from_16_bits)
}

fn from_16_bits(value: i16) -> f32 {
    f32::from(value) / 32768.0
}

/// `gain` is 0, or 1 and 2 for small values that were made 2 and 4 times larger.
fn scalar(reader: &mut BitReader<'_>, quantizer: u8, gain: u8) -> f32 {
    const BITS: [u32; LAST_QUANTIZER + 1 - FIRST_SCALAR as usize] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 14, 16];
    let place = usize::from(quantizer - FIRST_SCALAR);
    let bits = BITS[place];
    if gain == 0 {
        let steps = (1_u32 << bits) - 1;
        return 2.0 * reader.signed_bits(bits) as f32 / steps as f32;
    }
    let small_bits = bits - u32::from(gain);
    let small = reader.signed_bits(small_bits);
    // The lowest number says that a large value follows.
    if small != -1 << (small_bits - 1) {
        return small as f32 / (1_u32 << (bits - 1)) as f32;
    }
    let large = fraction(reader, if gain == 1 { bits - 1 } else { bits });
    let [slope, above, below] = REMAPPING[place][usize::from(gain) - 1].map(from_16_bits);
    large + large * slope + if large < 0.0 { below } else { above }
}

fn transform(values: [f32; MOST_BLOCKS]) -> [f32; MOST_BLOCKS] {
    static TURNS: LazyLock<[[f32; MOST_BLOCKS]; MOST_BLOCKS]> = LazyLock::new(|| {
        core::array::from_fn(|block| {
            core::array::from_fn(|index| {
                let angle = index as f32 * (2 * block + 1) as f32 * PI / 12.0;
                if index == 0 { 1.0 } else { SQRT_2 * angle.cos() }
            })
        })
    });
    TURNS
        .each_ref()
        .map(|turns| turns.iter().zip(values).map(|(turn, value)| turn * value).sum())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_share_codes() {
        // Two groups of three values with three steps, then one with seven steps.
        let mut reader = BitReader::new(&[0b1101_0000, 0b0011_0000]);
        let mut codes = Codes::default();
        let mut next = |quantizer| codes.value(&mut reader, quantizer);
        let third = 2.0 / 3.0;
        for value in [third, third, third, -third] {
            assert_eq!(next(1), Ok(value));
        }
        assert_eq!(next(3), Ok(6.0 / 7.0));
        assert_eq!(next(1), Ok(-third));
        assert_eq!(next(0), Ok(0.0));
    }

    #[test]
    fn codes_that_do_not_exist_are_damage() {
        assert_eq!(Codes::default().value(&mut BitReader::new(&[0xff]), 1), Err(WRONG_CODE));
        assert_eq!(Codes::default().value(&mut BitReader::new(&[0xff]), 3), Err(WRONG_CODE));
    }

    #[test]
    fn a_mean_stays_the_same_in_all_blocks() {
        let blocks = transform([0.5, 0.0, 0.0, 0.0, 0.0, 0.0]);
        assert!(blocks.iter().all(|value| (value - 0.5).abs() < 1e-6));
    }
}
