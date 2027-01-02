//! The coded spectrum of one channel of a granule.

#![expect(clippy::indexing_slicing, reason = "pairs and bands were counted before")]

use alloc::boxed::Box;

use super::{
    Fault,
    bands::{LINES, MAX_BANDS},
    side_info::Granule,
};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::{
    bits::BitReader,
    codecs::mpeg::huffman::{Codebooks, PairTable},
    lazy::LazyLock,
};

pub(super) type Spectrum = [f32; LINES];

/// Values from which on extra bits follow.
const LARGEST_SHORT_VALUE: u32 = 15;
const LARGEST_VALUE: usize = LARGEST_SHORT_VALUE as usize + (1 << 13);

/// `x ^ (4 / 3)`
static POWERS: LazyLock<Box<[f32]>> = LazyLock::new(|| {
    (0..LARGEST_VALUE)
        .map(|value| (value as f64).powf(4.0 / 3.0) as f32)
        .collect()
});

/// Reads the spectrum up to the bit `end` and returns the number of lines behind which all are 0.
pub(super) fn read(
    mut reader: BitReader<'_>,
    end: usize,
    granule: &Granule,
    gains: &[f32; MAX_BANDS],
    spectrum: &mut Spectrum,
) -> Result<usize, Fault> {
    let books = Codebooks::get();
    let coded = 2 * granule.pairs;
    let widths = granule.layout.widths();
    let mut line = 0;
    let mut region_end = 0;
    let mut bands = 0;
    for (index, &table) in granule.tables.iter().enumerate() {
        let count = granule.region_bands.get(index).copied().unwrap_or(usize::MAX);
        let more = widths[bands..].iter().take(count);
        bands += more.len();
        region_end += more.map(|&width| usize::from(width)).sum::<usize>();
        let last = region_end.min(coded);
        if last <= line {
            continue;
        }
        let part = &mut spectrum[line..last];
        match books.pairs(table)? {
            None => part.fill(0.0),
            Some(PairTable { codes, extra_bits: 0 }) => {
                let pair = |reader: &mut BitReader<'_>| {
                    let pair = codes.read(reader);
                    [small_value(reader, pair >> 4), small_value(reader, pair & 15)]
                };
                // Two pairs take 2 * (19 + 2) bits at most.
                let (twice, rest) = part.as_chunks_mut::<4>();
                for pairs in twice {
                    reader.refill();
                    let ([a, b], [c, d]) = (pair(&mut reader), pair(&mut reader));
                    *pairs = [a, b, c, d];
                }
                for values in rest.as_chunks_mut().0 {
                    reader.refill();
                    *values = pair(&mut reader);
                }
            }
            Some(PairTable { codes, extra_bits }) => {
                let powers = &**POWERS;
                for values in part.as_chunks_mut().0 {
                    reader.refill();
                    let pair = codes.read(&mut reader);
                    *values = [
                        value(&mut reader, powers, pair >> 4, extra_bits),
                        value(&mut reader, powers, pair & 15, extra_bits),
                    ];
                }
            }
        }
        line = last;
    }
    if reader.position() > end {
        return Err("the coded spectrum is longer than its granule says");
    }
    line = read_quads(&mut reader, end, books.quads(granule.second_quads), spectrum, coded)?;
    spectrum[line..].fill(0.0);

    let mut start = 0;
    for (&width, &gain) in widths.iter().zip(gains) {
        if start >= line {
            break;
        }
        let band = start..start + usize::from(width);
        start = band.end;
        spectrum[band].iter_mut().for_each(|value| *value *= gain);
    }
    Ok(line)
}

/// `x ^ (4 / 3)` for values without extra bits.
const SMALL_POWERS: [f32; 16] = [
    0.0,
    1.0,
    2.519_842_1,
    4.326_749,
    6.349_604,
    8.549_88,
    10.902_723,
    13.390_518,
    16.0,
    18.720_755,
    21.544_348,
    24.463_781,
    27.473_142,
    30.567_35,
    33.741_99,
    36.993_18,
];

/// A value with its sign, which follows only values that are not 0.
#[inline(always)]
fn small_value(reader: &mut BitReader<'_>, value: u16) -> f32 {
    signed(reader, SMALL_POWERS[usize::from(value & 15)], value != 0)
}

#[inline(always)]
fn value(reader: &mut BitReader<'_>, powers: &[f32], value: u16, extra_bits: u32) -> f32 {
    if u32::from(value) < LARGEST_SHORT_VALUE {
        return small_value(reader, value);
    }
    let extra = reader.peek(extra_bits) as usize;
    reader.skip(extra_bits);
    signed(reader, powers[LARGEST_SHORT_VALUE as usize + extra], true)
}

#[inline(always)]
fn signed(reader: &mut BitReader<'_>, magnitude: f32, has_sign: bool) -> f32 {
    let sign = (reader.peek(1) as u32) << 31;
    reader.skip(u32::from(has_sign));
    f32::from_bits(magnitude.to_bits() | if has_sign { sign } else { 0 })
}

/// Reads groups of four small values until the granule ends.
fn read_quads(
    reader: &mut BitReader<'_>,
    end: usize,
    codes: &super::super::huffman::Codebook,
    spectrum: &mut Spectrum,
    mut line: usize,
) -> Result<usize, Fault> {
    while reader.position() < end && line < LINES {
        reader.refill();
        let start = *reader;
        let group = codes.read(reader);
        let mut values = [0.0; 4];
        for (index, value) in values.iter_mut().enumerate() {
            *value = small_value(reader, group >> (3 - index) & 1);
        }
        if reader.position() > end {
            // Shine and others fill granules up with ones, which may end inside of a code.
            let left = (end - start.position()) as u32;
            if start.peek(left).count_ones() == left {
                break;
            }
            return Err("the coded spectrum does not end where its granule does");
        }
        let place = &mut spectrum[line..LINES.min(line + 4)];
        place.copy_from_slice(&values[..place.len()]);
        line += place.len();
    }
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn powers_agree_with_each_other() {
        for (value, &power) in SMALL_POWERS.iter().enumerate() {
            assert!((power - POWERS[value]).abs() < 1e-5);
        }
        assert_eq!(POWERS.len(), 8207);
    }
}
