//! Inverse transforms, ITU-T H.265 clause 8.6.4.

#[cfg(target_arch = "x86_64")]
mod avx2;

use crate::decoders::{common::with_avx2, hevc::format::Level};

/// Largest transform.
pub const MAX_SIDE: usize = 32;

/// Magnitudes in formula 8-319: entry `k` belongs to the angle of `k / 64` of half a turn.
const COSINES: [i32; 32] = [
    64, 90, 90, 90, 89, 88, 87, 85, 83, 82, 80, 78, 75, 73, 70, 67, 64, 61, 57, 54, 50, 46, 43, 38, 36, 31, 25, 22, 18,
    13, 9, 4,
];

/// Factors of the coefficient `frequency` for the first 16 of 32 samples. The others are the same with alternating
/// sign.
const fn factors() -> [[i32; MAX_SIDE / 2]; MAX_SIDE] {
    let mut table = [[0; MAX_SIDE / 2]; MAX_SIDE];
    let mut frequency = 0;
    while frequency < MAX_SIDE {
        let mut sample = 0;
        while sample < MAX_SIDE / 2 {
            let angle = frequency * (2 * sample + 1) % 128;
            let mirrored = if angle > 64 { 128 - angle } else { angle };
            table[frequency][sample] = if mirrored > 32 {
                -COSINES[64 - mirrored]
            } else {
                COSINES[mirrored]
            };
            sample += 1;
        }
        frequency += 1;
    }
    table
}

/// The first half of the rows of the matrix of 32x32, those of smaller ones are among them.
pub static FACTORS: [[i32; MAX_SIDE / 2]; MAX_SIDE] = factors();

/// Range of coefficients and rounding for the depth of a plane.
#[derive(Clone, Copy, Debug)]
pub struct Precision {
    pub depth: u32,
    pub is_extended: bool,
}

impl Precision {
    /// `log2TransformRange`
    pub const fn range_bits(self) -> u32 {
        if self.is_extended && self.depth > 9 {
            self.depth + 6
        } else {
            15
        }
    }

    pub const fn lowest(self) -> i32 {
        -(1 << self.range_bits())
    }

    pub const fn highest(self) -> i32 {
        (1 << self.range_bits()) - 1
    }

    /// `bdShift` of formula 8-295
    pub const fn final_shift(self) -> u32 {
        let shift = 20 - self.depth;
        if self.is_extended && shift < 11 { 11 } else { shift }
    }
}

/// Part of a block outside of which all coefficients are zero.
#[derive(Clone, Copy, Debug)]
pub struct Extent {
    pub columns: usize,
    pub rows: usize,
}

const FIRST_SHIFT: u32 = 7;

/// Turns the coefficients of a square block into its residual.
pub fn inverse_cosine<L: Level>(block: &mut [L], log2_side: usize, extent: Extent, precision: Precision) {
    if extent.columns == 1 && extent.rows == 1 {
        let (lowest, highest) = (precision.lowest(), precision.highest());
        let first = L::round(block[0].times(COSINES[0]), FIRST_SHIFT, lowest, highest);
        let value = L::round(first.times(COSINES[0]), precision.final_shift(), i32::MIN, i32::MAX);
        block[..1 << (2 * log2_side)].fill(value);
        return;
    }
    #[cfg(target_arch = "x86_64")]
    if let Some(words) = L::words_mut(block)
        && crate::decoders::common::simd::has_avx2()
    {
        let shifts = [FIRST_SHIFT, precision.final_shift()];
        // SAFETY: the processor was just asked for these features.
        return unsafe { avx2::inverse(words, log2_side, extent, shifts) };
    }
    inverse_portable(block, log2_side, extent, precision);
}

fn inverse_portable<L: Level>(block: &mut [L], log2_side: usize, extent: Extent, precision: Precision) {
    match log2_side {
        2 => inverse_4(block, extent, precision),
        3 => inverse_8(block, extent, precision),
        4 => inverse_16(block, extent, precision),
        _ => inverse_32(block, extent, precision),
    }
}

fn inverse_4<L: Level>(block: &mut [L], extent: Extent, precision: Precision) {
    with_avx2!(inverse_of_4::<L: Level>(block: &mut [L], extent: Extent, precision: Precision));
}

fn inverse_8<L: Level>(block: &mut [L], extent: Extent, precision: Precision) {
    with_avx2!(inverse_of_8::<L: Level>(block: &mut [L], extent: Extent, precision: Precision));
}

fn inverse_16<L: Level>(block: &mut [L], extent: Extent, precision: Precision) {
    with_avx2!(inverse_of_16::<L: Level>(block: &mut [L], extent: Extent, precision: Precision));
}

fn inverse_32<L: Level>(block: &mut [L], extent: Extent, precision: Precision) {
    with_avx2!(inverse_of_32::<L: Level>(block: &mut [L], extent: Extent, precision: Precision));
}

#[inline(always)]
fn inverse_of_4<L: Level>(block: &mut [L], extent: Extent, precision: Precision) {
    inverse::<L, 4, 16, 4>(block, extent, precision);
}

#[inline(always)]
fn inverse_of_8<L: Level>(block: &mut [L], extent: Extent, precision: Precision) {
    inverse::<L, 8, 64, 8>(block, extent, precision);
}

#[inline(always)]
fn inverse_of_16<L: Level>(block: &mut [L], extent: Extent, precision: Precision) {
    inverse::<L, 16, 256, 8>(block, extent, precision);
}

#[inline(always)]
fn inverse_of_32<L: Level>(block: &mut [L], extent: Extent, precision: Precision) {
    inverse::<L, 32, 1024, 8>(block, extent, precision);
}

#[inline(always)]
fn inverse<L: Level, const SIDE: usize, const AREA: usize, const LANES: usize>(
    block: &mut [L],
    extent: Extent,
    precision: Precision,
) {
    let block: &mut [L; AREA] = block.first_chunk_mut().expect("a whole block");
    let mut turned = [L::default(); AREA];
    let (lowest, highest) = (precision.lowest(), precision.highest());
    for column in (0..extent.columns).step_by(LANES) {
        one_dimension::<L, SIDE, LANES>(&block[column..], extent.rows, &mut turned[column * SIDE..], |sum| {
            L::round(sum, FIRST_SHIFT, lowest, highest)
        });
    }
    let shift = precision.final_shift();
    for column in (0..SIDE).step_by(LANES) {
        one_dimension::<L, SIDE, LANES>(&turned[column..], extent.columns, &mut block[column * SIDE..], |sum| {
            L::round(sum, shift, i32::MIN, i32::MAX)
        });
    }
}

/// Transforms neighbouring columns at once. The result is turned: every column of the input becomes a row.
#[inline(always)]
fn one_dimension<L: Level, const SIDE: usize, const LANES: usize>(
    input: &[L],
    rows: usize,
    output: &mut [L],
    round: impl Fn(L::Sum) -> L,
) {
    let row = |frequency: usize| -> [L; LANES] { *input[frequency * SIDE..].first_chunk().expect("a whole row") };
    let mut samples = [[L::Sum::default(); LANES]; SIDE];
    let first = row(0);
    let middle = if rows > SIDE / 2 {
        row(SIDE / 2)
    } else {
        [L::default(); LANES]
    };
    for lane in 0..LANES {
        let (even, odd) = (first[lane].times(COSINES[0]), middle[lane].times(COSINES[16]));
        samples[0][lane] = L::add(even, odd);
        samples[1][lane] = L::subtract(even, odd);
    }
    // the even frequencies of a transform are the transform of half the size, the odd ones are added here
    let mut half = 2;
    while half < SIDE {
        let step = SIDE / 2 / half;
        let mut odd = [[L::Sum::default(); LANES]; MAX_SIDE / 2];
        for frequency in (step..rows).step_by(2 * step) {
            let coefficients = row(frequency);
            let factors = &FACTORS[frequency * (MAX_SIDE / SIDE)];
            for (sums, &factor) in odd[..half].iter_mut().zip(factors) {
                for lane in 0..LANES {
                    sums[lane] += coefficients[lane].times(factor);
                }
            }
        }
        for sample in 0..half {
            for lane in 0..LANES {
                let (even, odd) = (samples[sample][lane], odd[sample][lane]);
                samples[sample][lane] = L::add(even, odd);
                samples[2 * half - 1 - sample][lane] = L::subtract(even, odd);
            }
        }
        half *= 2;
    }
    for (sample, values) in samples.iter().enumerate() {
        for (lane, &value) in values.iter().enumerate() {
            output[lane * SIDE + sample] = round(value);
        }
    }
}

/// Formula 8-316
pub const SINES: [[i32; 4]; 4] = [
    [29, 55, 74, 84],
    [74, 74, 0, -74],
    [84, -29, -74, 55],
    [55, -84, 74, -29],
];

/// The transform of luma blocks of 4x4 with intra prediction.
pub fn inverse_sine<L: Level>(block: &mut [L], precision: Precision) {
    const SIDE: usize = 4;
    let block: &mut [L; SIDE * SIDE] = block.first_chunk_mut().expect("a whole block");
    let (lowest, highest) = (precision.lowest(), precision.highest());
    let turned = sine_stage(block, |sum| L::round(sum, FIRST_SHIFT, lowest, highest));
    *block = sine_stage(&turned, |sum| {
        L::round(sum, precision.final_shift(), i32::MIN, i32::MAX)
    });
}

#[inline(always)]
fn sine_stage<L: Level>(input: &[L; 16], round: impl Fn(L::Sum) -> L) -> [L; 16] {
    let mut output = [L::default(); 16];
    for sample in 0..4 {
        for column in 0..4 {
            let mut sum = L::Sum::default();
            for frequency in 0..4 {
                sum += input[frequency * 4 + column].times(SINES[frequency][sample]);
            }
            output[column * 4 + sample] = round(sum);
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    const EIGHT_BITS: Precision = Precision {
        depth: 8,
        is_extended: false,
    };

    /// The sums of the specification without any shortcut.
    fn reference(block: &[i16], side: usize) -> Vec<i16> {
        let factor = |frequency: usize, sample: usize| {
            let frequency = frequency * (MAX_SIDE / side);
            if sample < 16 {
                FACTORS[frequency][sample]
            } else if frequency.is_multiple_of(2) {
                FACTORS[frequency][31 - sample]
            } else {
                -FACTORS[frequency][31 - sample]
            }
        };
        let stage = |input: &[i16], shift: u32| -> Vec<i16> {
            let mut output = vec![0; side * side];
            for (index, value) in output.iter_mut().enumerate() {
                let (column, sample) = (index / side, index % side);
                let sum: i64 = (0..side)
                    .map(|frequency| i64::from(input[frequency * side + column]) * i64::from(factor(frequency, sample)))
                    .sum();
                *value = ((sum + (1 << (shift - 1))) >> shift).clamp(-32768, 32767) as i16;
            }
            output
        };
        stage(&stage(block, 7), 12)
    }

    #[test]
    fn rows_of_the_matrix() {
        assert_eq!(
            FACTORS[1],
            [90, 90, 88, 85, 82, 78, 73, 67, 61, 54, 46, 38, 31, 22, 13, 4]
        );
        assert_eq!(
            FACTORS[31],
            [4, -13, 22, -31, 38, -46, 54, -61, 67, -73, 78, -82, 85, -88, 90, -90]
        );
        assert_eq!(
            FACTORS[12],
            [75, -18, -89, -50, 50, 89, 18, -75, -75, 18, 89, 50, -50, -89, -18, 75]
        );
    }

    #[test]
    fn all_sizes_match_the_plain_sums() {
        let mut seed = 1_u32;
        for log2_side in 2..=5 {
            let side = 1 << log2_side;
            for (columns, rows) in [
                (side, side),
                (1, 1),
                (2, side),
                (side, 1),
                (3, 2),
                (side / 2, side / 2 + 1),
            ] {
                let mut block = vec![0_i16; side * side];
                for (index, value) in block.iter_mut().enumerate() {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    if index % side < columns && index / side < rows {
                        *value = (seed >> 16) as i16 >> (seed % 8);
                    }
                }
                let expected = reference(&block, side);
                let extent = Extent { columns, rows };
                let mut other = block.clone();
                inverse_cosine(&mut block, log2_side, extent, EIGHT_BITS);
                assert_eq!(block, expected, "{side} {columns} {rows}");
                inverse_portable(&mut other, log2_side, extent, EIGHT_BITS);
                assert_eq!(other, expected, "{side} {columns} {rows}");
            }
        }
    }

    #[test]
    fn sine_of_the_lowest_frequency() {
        let mut block = [0_i16; 16];
        block[0] = 64;
        inverse_sine(&mut block, EIGHT_BITS);
        // 64 * 29 / 128 = 14.5 and 64 * 84 / 128 = 42 for the first stage
        assert_eq!((block[0], block[15]), (0, 1));
    }
}
