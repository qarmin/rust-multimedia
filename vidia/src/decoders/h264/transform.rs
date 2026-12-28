//! Inverse transforms, clauses 8.5.10 to 8.5.15. Coefficients lie column by column, so that a loop over an array of them
//! does the same for all rows.

use crate::decoders::{
    common::with_avx2,
    h264::picture::{Coefficient, Sample},
};

/// Fraction bits of the transformed values.
const FRACTION: u32 = 6;

/// Clause 8.5.12.2 for one dimension.
#[inline(always)]
fn small_pass<C: Coefficient>(from: &[[C; 4]; 4]) -> [[C; 4]; 4] {
    let mut to = [[C::default(); 4]; 4];
    for lane in 0..4 {
        let sum = from[0][lane].plus(from[2][lane]);
        let difference = from[0][lane].minus(from[2][lane]);
        let odd_difference = from[1][lane].shifted::<1>().minus(from[3][lane]);
        let odd_sum = from[1][lane].plus(from[3][lane].shifted::<1>());
        to[0][lane] = sum.plus(odd_sum);
        to[1][lane] = difference.plus(odd_difference);
        to[2][lane] = difference.minus(odd_difference);
        to[3][lane] = sum.minus(odd_sum);
    }
    to
}

#[inline(always)]
fn transposed<C: Coefficient, const N: usize>(from: &[[C; N]; N]) -> [[C; N]; N] {
    let mut to = [[C::default(); N]; N];
    for row in 0..N {
        for column in 0..N {
            to[row][column] = from[column][row];
        }
    }
    to
}

/// Clause 8.5.13.2 for one dimension.
#[inline(always)]
fn large_pass<C: Coefficient>(from: &[[C; 8]; 8]) -> [[C; 8]; 8] {
    let mut to = [[C::default(); 8]; 8];
    for lane in 0..8 {
        let value = |index: usize| from[index][lane];
        let half_more = |value: C| value.plus(value.shifted::<1>());
        let e0 = value(0).plus(value(4));
        let e1 = value(5).minus(value(3)).minus(half_more(value(7)));
        let e2 = value(0).minus(value(4));
        let e3 = value(1).plus(value(7)).minus(half_more(value(3)));
        let e4 = value(2).shifted::<1>().minus(value(6));
        let e5 = value(7).minus(value(1)).plus(half_more(value(5)));
        let e6 = value(2).plus(value(6).shifted::<1>());
        let e7 = value(3).plus(value(5)).plus(half_more(value(1)));
        let (f0, f6) = (e0.plus(e6), e0.minus(e6));
        let (f2, f4) = (e2.plus(e4), e2.minus(e4));
        let (f1, f7) = (e1.plus(e7.shifted::<2>()), e7.minus(e1.shifted::<2>()));
        let (f3, f5) = (e3.plus(e5.shifted::<2>()), e3.shifted::<2>().minus(e5));
        to[0][lane] = f0.plus(f7);
        to[1][lane] = f2.plus(f5);
        to[2][lane] = f4.plus(f3);
        to[3][lane] = f6.plus(f1);
        to[4][lane] = f6.minus(f1);
        to[5][lane] = f4.minus(f3);
        to[6][lane] = f2.minus(f5);
        to[7][lane] = f0.minus(f7);
    }
    to
}

/// Adds a residual to the prediction.
#[inline(always)]
fn add_row<S: Sample, const N: usize>(samples: &mut [S; N], residual: &[S::Coefficient; N], largest: i32) {
    for index in 0..N {
        let value = samples[index].get() + residual[index].get();
        samples[index] = S::new(value.clamp(0, largest));
    }
}

#[inline(always)]
fn add_block<S: Sample, const N: usize>(
    rows: &[[S::Coefficient; N]; N],
    samples: &mut [S],
    stride: usize,
    largest: i32,
) {
    let half = S::Coefficient::new(1 << (FRACTION - 1));
    for (row, samples) in rows.iter().zip(samples.chunks_mut(stride)) {
        let mut residual = [S::Coefficient::default(); N];
        for index in 0..N {
            residual[index] = row[index].plus(half).shifted::<FRACTION>();
        }
        if let Some(samples) = samples.first_chunk_mut::<N>() {
            add_row::<S, N>(samples, &residual, largest);
        }
    }
}

/// Transforms a block of 4x4 coefficients, adds it to the samples and clears it.
pub(crate) fn add_small<S: Sample>(
    coefficients: &mut [S::Coefficient; 16],
    samples: &mut [S],
    stride: usize,
    largest: i32,
) {
    let columns = coefficients.as_chunks::<4>().0;
    let mut block = [[S::Coefficient::default(); 4]; 4];
    block.copy_from_slice(columns);
    *coefficients = [S::Coefficient::default(); 16];
    let rows = small_pass(&transposed(&small_pass(&block)));
    add_block::<S, 4>(&rows, samples, stride, largest);
}

#[inline(always)]
fn add_large_portable<S: Sample>(
    coefficients: &mut [S::Coefficient; 64],
    samples: &mut [S],
    stride: usize,
    largest: i32,
) {
    let columns = coefficients.as_chunks::<8>().0;
    let mut block = [[S::Coefficient::default(); 8]; 8];
    block.copy_from_slice(columns);
    *coefficients = [S::Coefficient::default(); 64];
    let rows = large_pass(&transposed(&large_pass(&block)));
    add_block::<S, 8>(&rows, samples, stride, largest);
}

/// Transforms a block of 8x8 coefficients, adds it to the samples and clears it.
pub(crate) fn add_large<S: Sample>(
    coefficients: &mut [S::Coefficient; 64],
    samples: &mut [S],
    stride: usize,
    largest: i32,
) {
    with_avx2!(add_large_portable::<S: Sample>(
        coefficients: &mut [S::Coefficient; 64],
        samples: &mut [S],
        stride: usize,
        largest: i32,
    ));
}

/// Adds the same value to all samples, for a block of `N` by `N` whose only coefficient is `value`.
pub(crate) fn add_dc<S: Sample, const N: usize>(value: S::Coefficient, samples: &mut [S], stride: usize, largest: i32) {
    let value = (value.get() + (1 << (FRACTION - 1))) >> FRACTION;
    for samples in samples.chunks_mut(stride).take(N) {
        for sample in samples.iter_mut().take(N) {
            *sample = S::new((sample.get() + value).clamp(0, largest));
        }
    }
}

/// How a block without transform goes on from its neighbours, clause 8.5.15.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Accumulation {
    None,
    Down,
    Right,
}

/// Adds coefficients that are residuals themselves, clause 8.5.15, and clears them.
pub(crate) fn add_plain<S: Sample>(
    coefficients: &mut [S::Coefficient],
    (width, height): (usize, usize),
    samples: &mut [S],
    stride: usize,
    accumulation: Accumulation,
    largest: i32,
) {
    // coefficients lie column by column
    match accumulation {
        Accumulation::None => {}
        Accumulation::Down => {
            for column in coefficients.chunks_exact_mut(height).take(width) {
                for row in 1..height {
                    column[row] = column[row].plus(column[row - 1]);
                }
            }
        }
        Accumulation::Right => {
            for index in height..width * height {
                coefficients[index] = coefficients[index].plus(coefficients[index - height]);
            }
        }
    }
    for (row, samples) in samples.chunks_mut(stride).take(height).enumerate() {
        for (column, sample) in samples.iter_mut().take(width).enumerate() {
            let value = sample.get() + coefficients[column * height + row].get();
            *sample = S::new(value.clamp(0, largest));
        }
    }
    coefficients[..width * height].fill(S::Coefficient::default());
}

/// Clause 8.5.10 without the scaling: the DC values of 4x4 blocks, row by row or column by column.
pub(crate) fn whole_dc(values: &mut [i32; 16]) {
    let pass = |values: &mut [i32; 16], step: usize, stride: usize| {
        for line in 0..4 {
            let [a, b, c, d] = [0, 1, 2, 3].map(|index| values[line * stride + index * step]);
            let (outer, inner) = (a.wrapping_add(b), c.wrapping_add(d));
            let (outer_difference, inner_difference) = (a.wrapping_sub(b), c.wrapping_sub(d));
            values[line * stride] = outer.wrapping_add(inner);
            values[line * stride + step] = outer.wrapping_sub(inner);
            values[line * stride + 2 * step] = outer_difference.wrapping_sub(inner_difference);
            values[line * stride + 3 * step] = outer_difference.wrapping_add(inner_difference);
        }
    };
    pass(values, 1, 4);
    pass(values, 4, 1);
}

/// Clause 8.5.11.1: the DC values of the blocks of chroma, row by row, two or four rows of two.
pub(crate) fn chroma_dc(values: &mut [i32; 8], rows: usize) {
    for pair in values.as_chunks_mut::<2>().0 {
        *pair = [pair[0].wrapping_add(pair[1]), pair[0].wrapping_sub(pair[1])];
    }
    for column in 0..2 {
        if rows == 2 {
            let (upper, lower) = (values[column], values[column + 2]);
            values[column] = upper.wrapping_add(lower);
            values[column + 2] = upper.wrapping_sub(lower);
            continue;
        }
        let [a, b, c, d] = [0, 2, 4, 6].map(|row| values[column + row]);
        let (first, second) = (a.wrapping_add(b), c.wrapping_add(d));
        let (first_difference, second_difference) = (a.wrapping_sub(b), c.wrapping_sub(d));
        values[column] = first.wrapping_add(second);
        values[column + 2] = first.wrapping_sub(second);
        values[column + 4] = first_difference.wrapping_sub(second_difference);
        values[column + 6] = first_difference.wrapping_add(second_difference);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_blocks_have_only_the_first_coefficient() {
        let mut small = [0_i16; 16];
        small[0] = 640;
        let mut samples = [100_u8; 8 * 8];
        add_small::<u8>(&mut small, &mut samples, 8, 255);
        assert!(
            samples
                .chunks(8)
                .take(4)
                .all(|row| row == [110, 110, 110, 110, 100, 100, 100, 100])
        );
        assert_eq!(small, [0; 16]);

        let mut large = [0_i32; 64];
        large[0] = -6400;
        let mut samples = [1000_u16; 8 * 8];
        add_large::<u16>(&mut large, &mut samples, 8, 1023);
        assert_eq!(samples, [900; 64]);
        add_dc::<u16, 8>(6400 * 64, &mut samples, 8, 1023);
        assert_eq!(samples, [1023; 64]);
    }

    #[test]
    fn the_first_index_of_a_coefficient_is_its_column() {
        // c01 of the text changes along a row
        let mut block = [0_i16; 16];
        block[4] = 128;
        let mut samples = [100_u8; 16];
        add_small::<u8>(&mut block, &mut samples, 4, 255);
        assert_eq!(samples[..4], samples[4..8]);
        assert_eq!(samples[..4], [102, 101, 99, 98]);
    }

    #[test]
    fn residuals_add_up_along_the_prediction() {
        let mut residual = [1_i16; 16];
        let mut samples = [10_u8; 16];
        add_plain::<u8>(&mut residual, (4, 4), &mut samples, 4, Accumulation::Right, 255);
        assert_eq!(samples[4..8], [11, 12, 13, 14]);
        let mut residual = [1_i16; 16];
        add_plain::<u8>(&mut residual, (4, 4), &mut samples, 4, Accumulation::Down, 255);
        assert_eq!([samples[0], samples[4], samples[8], samples[12]], [12, 13, 14, 15]);
    }

    #[test]
    fn dc_transforms_undo_themselves_up_to_a_factor() {
        let mut values = std::array::from_fn(|index| index as i32 * 3 - 7);
        let before = values;
        whole_dc(&mut values);
        whole_dc(&mut values);
        assert_eq!(values, before.map(|value| value * 16));

        let mut chroma = [5, -3, 8, 0, 0, 0, 0, 0];
        chroma_dc(&mut chroma, 2);
        assert_eq!(chroma[..4], [10, 16, -6, 0]);
        let mut chroma = [1, 0, 0, 0, 0, 0, 0, 0];
        chroma_dc(&mut chroma, 4);
        assert_eq!(chroma, [1; 8]);
    }
}
