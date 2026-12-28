//! Coefficients and their transforms, RFC 6386 sections 13 and 14.

#![expect(
    clippy::inline_always,
    reason = "code outside of a function with AVX2 has to be a part of it to be compiled for it"
)]

use wide::{i16x8, u8x16};

use super::{
    bits::BoolDecoder,
    header::Quantizers,
    tables::{COEFF_BANDS, DCT_CAT_BASE, PROB_DCT_CAT, TokenProbs, ZIGZAG},
};
use crate::decoders::common::with_avx2;

pub(super) const LUMA_BLOCKS: usize = 16;
pub(super) const BLOCKS: usize = 24;
pub type Coefficients = [i32; 16];

/// First index of the token probabilities.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    LumaWithoutDc = 0,
    SecondLuma = 1,
    Chroma = 2,
    Luma = 3,
}

/// Whether the blocks along one edge had coefficients: four of luma, two each of U and V, the second luma transform.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct EdgeContext([bool; 9]);

const SECOND_LUMA: usize = 8;

impl EdgeContext {
    /// After a macroblock without coefficients.
    pub(super) fn clear(&mut self, has_second_luma: bool) {
        let second = self.0[SECOND_LUMA] && !has_second_luma;
        self.0 = [false; 9];
        self.0[SECOND_LUMA] = second;
    }
}

/// Coefficients of a macroblock: 16 blocks of luma, 4 of U and 4 of V.
pub(super) struct Residual {
    /// Only zeros where a block is not coded.
    pub(super) blocks: [Coefficients; BLOCKS],
    pub(super) is_coded: [bool; BLOCKS],
}

impl Residual {
    pub(super) const EMPTY: Self = Self {
        blocks: [[0; 16]; BLOCKS],
        is_coded: [false; BLOCKS],
    };

    pub(super) fn clear(&mut self) {
        for (block, is_coded) in self.blocks.iter_mut().zip(&mut self.is_coded) {
            if std::mem::take(is_coded) {
                *block = [0; 16];
            }
        }
    }

    /// Reads the tokens and undoes the second luma transform. Returns whether there was any coefficient.
    pub(super) fn read(
        &mut self,
        bits: &mut BoolDecoder<'_>,
        probabilities: &TokenProbs,
        quantizers: &Quantizers,
        has_second_luma: bool,
        above: &mut EdgeContext,
        left: &mut EdgeContext,
    ) -> bool {
        let residual = self;
        with_avx2!(
            read(
                residual: &mut Residual,
                bits: &mut BoolDecoder<'_>,
                probabilities: &TokenProbs,
                quantizers: &Quantizers,
                has_second_luma: bool,
                above: &mut EdgeContext,
                left: &mut EdgeContext,
            ) -> bool
        )
    }

    #[inline(always)]
    fn read_portable(
        &mut self,
        shared_bits: &mut BoolDecoder<'_>,
        probabilities: &TokenProbs,
        quantizers: &Quantizers,
        has_second_luma: bool,
        above: &mut EdgeContext,
        left: &mut EdgeContext,
    ) -> bool {
        self.clear();
        // a copy can stay in registers
        let mut bits = shared_bits.clone();
        let mut any = false;
        let mut kind = Kind::Luma;
        if has_second_luma {
            kind = Kind::LumaWithoutDc;
            let mut block = [0; 16];
            let context = usize::from(above.0[SECOND_LUMA]) + usize::from(left.0[SECOND_LUMA]);
            let coded = read_block(
                &mut bits,
                probabilities,
                Kind::SecondLuma,
                context,
                quantizers.luma_dc,
                &mut block,
            );
            (above.0[SECOND_LUMA], left.0[SECOND_LUMA]) = (coded, coded);
            any |= coded;
            if coded {
                let values = inverse_walsh_hadamard(&block);
                for ((target, is_coded), value) in self.blocks.iter_mut().zip(&mut self.is_coded).zip(values) {
                    target[0] = value;
                    *is_coded = value != 0;
                }
            }
        }
        for index in 0..BLOCKS {
            let (kind, factors, column, row) = if index < LUMA_BLOCKS {
                (kind, quantizers.luma, index % 4, index / 4)
            } else {
                let plane = (index - LUMA_BLOCKS) / 4;
                (
                    Kind::Chroma,
                    quantizers.chroma,
                    4 + plane * 2 + index % 2,
                    4 + plane * 2 + index / 2 % 2,
                )
            };
            let context = usize::from(above.0[column]) + usize::from(left.0[row]);
            let coded = read_block(
                &mut bits,
                probabilities,
                kind,
                context,
                factors,
                &mut self.blocks[index],
            );
            (above.0[column], left.0[row]) = (coded, coded);
            self.is_coded[index] |= coded;
            any |= coded;
        }
        *shared_bits = bits;
        any
    }
}

#[inline(always)]
fn read(
    residual: &mut Residual,
    bits: &mut BoolDecoder<'_>,
    probabilities: &TokenProbs,
    quantizers: &Quantizers,
    has_second_luma: bool,
    above: &mut EdgeContext,
    left: &mut EdgeContext,
) -> bool {
    residual.read_portable(bits, probabilities, quantizers, has_second_luma, above, left)
}

/// Returns whether the block has any token besides the end.
#[inline(always)]
fn read_block(
    bits: &mut BoolDecoder<'_>,
    probabilities: &TokenProbs,
    kind: Kind,
    mut context: usize,
    [dc, ac]: [i32; 2],
    block: &mut Coefficients,
) -> bool {
    let bands = &probabilities[kind as usize];
    let first = usize::from(kind == Kind::LumaWithoutDc);
    let mut index = first;
    let mut may_end = true;
    while index < 16 {
        let tree = &bands[usize::from(COEFF_BANDS[index])][context];
        if may_end && !bits.bool(tree[0]) {
            return index > first;
        }
        if !bits.bool(tree[1]) {
            may_end = false;
            context = 0;
            index += 1;
            continue;
        }
        let magnitude = read_magnitude(bits, tree);
        let value = if bits.flag() { -magnitude } else { magnitude };
        block[usize::from(ZIGZAG[index])] = value * if index == 0 { dc } else { ac };
        may_end = true;
        context = if magnitude == 1 { 1 } else { 2 };
        index += 1;
    }
    true
}

#[inline(always)]
fn read_magnitude(bits: &mut BoolDecoder<'_>, tree: &[u8; 11]) -> i32 {
    if !bits.bool(tree[2]) {
        return 1;
    }
    if !bits.bool(tree[3]) {
        return if bits.bool(tree[4]) {
            3 + i32::from(bits.bool(tree[5]))
        } else {
            2
        };
    }
    let category = if !bits.bool(tree[6]) {
        usize::from(bits.bool(tree[7]))
    } else if !bits.bool(tree[8]) {
        2 + usize::from(bits.bool(tree[9]))
    } else {
        4 + usize::from(bits.bool(tree[10]))
    };
    let extra = PROB_DCT_CAT[category]
        .iter()
        .take_while(|&&probability| probability != 0)
        .fold(0, |value, &probability| value << 1 | i32::from(bits.bool(probability)));
    i32::from(DCT_CAT_BASE[category]) + extra
}

/// Section 14.3; the results are the DC coefficients of the blocks of luma.
pub fn inverse_walsh_hadamard(input: &Coefficients) -> Coefficients {
    let mut columns = [0; 16];
    for i in 0..4 {
        let (a, b) = (input[i] + input[12 + i], input[4 + i] + input[8 + i]);
        let (c, d) = (input[4 + i] - input[8 + i], input[i] - input[12 + i]);
        columns[i] = a + b;
        columns[4 + i] = c + d;
        columns[8 + i] = a - b;
        columns[12 + i] = d - c;
    }
    let mut output = [0; 16];
    for (output, row) in output.as_chunks_mut::<4>().0.iter_mut().zip(columns.as_chunks::<4>().0) {
        let (a, b) = (row[0] + row[3], row[1] + row[2]);
        let (c, d) = (row[1] - row[2], row[0] - row[3]);
        *output = [a + b, c + d, a - b, d - c].map(|value| (value + 3) >> 3);
    }
    output
}

/// One dimension of the inverse DCT, section 14.4.
fn butterfly([a, b, c, d]: [i32; 4]) -> [i32; 4] {
    /// sqrt(2) * sin(pi / 8) and sqrt(2) * cos(pi / 8) - 1 with 16 fractional bits
    const SINE: i64 = 35468;
    const COSINE: i64 = 20091;
    let sine = |value: i32| ((i64::from(value) * SINE) >> 16) as i32;
    let cosine = |value: i32| value + ((i64::from(value) * COSINE) >> 16) as i32;
    let (even, odd) = (a + c, a - c);
    let (first, second) = (sine(b) - cosine(d), cosine(b) + sine(d));
    [even + second, odd + first, odd - first, even - second]
}

/// Adds the inverse DCT of a block to the 4x4 samples at `offset`.
pub fn add_inverse_dct(block: &Coefficients, samples: &mut [u8], offset: usize, stride: usize) {
    /// Below it all numbers of the transform fit into 16 bits, as each of its two passes makes them less than four
    /// times larger.
    const SMALL: i32 = 1 << 11;
    let samples = &mut samples[offset..offset + 3 * stride + 4];
    let rest = block[1..].iter().fold(0, |all, &value| all | value);
    if rest == 0 {
        let value = (block[0] + 4) >> 3;
        for row in samples.chunks_mut(stride) {
            row[..4].iter_mut().for_each(|sample| *sample = moved(*sample, value));
        }
    } else if block
        .iter()
        .fold(0, |all, &value| all | if value < 0 { !value } else { value })
        < SMALL
    {
        add_small_inverse_dct(block, samples, stride);
    } else {
        add_any_inverse_dct(block, samples, stride);
    }
}

#[inline]
fn moved(sample: u8, value: i32) -> u8 {
    (i32::from(sample) + value).clamp(0, 255) as u8
}

fn add_any_inverse_dct(block: &Coefficients, samples: &mut [u8], stride: usize) {
    let mut columns = [[0; 4]; 4];
    for i in 0..4 {
        let column = butterfly([block[i], block[4 + i], block[8 + i], block[12 + i]]);
        for (row, value) in columns.iter_mut().zip(column) {
            row[i] = value;
        }
    }
    for (samples, row) in samples.chunks_mut(stride).zip(columns) {
        for (sample, value) in samples[..4].iter_mut().zip(butterfly(row)) {
            *sample = moved(*sample, (value + 4) >> 3);
        }
    }
}

/// The same as [`butterfly`] for four columns of small numbers, of which the first and third row come in one vector and
/// the others in the second. The results are transposed and in the same order.
#[inline]
fn small_butterflies([even, odd]: [i16x8; 2]) -> [i16x8; 2] {
    // the first is too large for 16 bits, so that it is one less and the number itself is added
    const SINE: i16x8 = i16x8::splat((35468 - (1 << 16)) as i16);
    const COSINE: i16x8 = i16x8::splat(20091);
    let [a, c] = halves(even);
    let sines = halves(odd + odd.mul_keep_high(SINE));
    let cosines = halves(odd + odd.mul_keep_high(COSINE));
    let (sum, difference) = (a + c, a - c);
    let (first, second) = (sines[0] - cosines[1], cosines[0] + sines[1]);
    let rows = [sum + second, difference + first, difference - first, sum - second];
    let (upper, lower) = (rows[0].interleave_low(rows[2]), rows[1].interleave_low(rows[3]));
    // each holds two columns
    let (left, right) = (upper.interleave_low(lower), upper.interleave_high(lower));
    let ([first, second], [third, fourth]) = (halves(left), halves(right));
    [joined(first, third), joined(second, fourth)]
}

/// The halves of a vector, each in the lower half of the result.
#[inline]
fn halves(vector: i16x8) -> [i16x8; 2] {
    let mut lanes = vector.to_array();
    lanes.copy_within(4.., 0);
    [vector, i16x8::from(lanes)]
}

/// The lower halves of both.
#[inline]
fn joined(first: i16x8, second: i16x8) -> i16x8 {
    let mut lanes = first.to_array();
    lanes[4..].copy_from_slice(&second.to_array()[..4]);
    i16x8::from(lanes)
}

fn add_small_inverse_dct(block: &Coefficients, samples: &mut [u8], stride: usize) {
    let row = |index: usize| std::array::from_fn(|lane| block[4 * index + lane % 4] as i16);
    let pair = |first, second| joined(i16x8::from(row(first)), i16x8::from(row(second)));
    let columns = small_butterflies([pair(0, 2), pair(1, 3)]);
    let [even, odd] = small_butterflies(columns).map(|rows| (rows + i16x8::splat(4)) >> 3);
    let values = [even, odd].map(halves);
    for (index, samples) in samples.chunks_mut(stride).enumerate() {
        let Some(samples) = samples.first_chunk_mut::<4>() else {
            return;
        };
        let mut before = [0; 16];
        before[..4].copy_from_slice(samples);
        let sums = i16x8::from_u8x16_low(u8x16::from(before)) + values[index % 2][index / 2];
        let [a, b, c, d, ..] = u8x16::narrow_i16x8(sums, sums).to_array();
        *samples = [a, b, c, d];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_numbers_give_the_same_as_any() {
        let mut state = 7_u32;
        let mut random = || {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (state >> 16) as i32
        };
        for round in 0..20_000 {
            let largest = [3, 40, 600, 2047][round % 4];
            let block: Coefficients = std::array::from_fn(|index| {
                let is_used = index % (1 + round % 5) == 0;
                if is_used {
                    random() % (2 * largest + 1) - largest
                } else {
                    0
                }
            });
            let mut results = [[random() as u8; 4 * 5]; 3];
            add_any_inverse_dct(&block, &mut results[0], 5);
            add_small_inverse_dct(&block, &mut results[1], 5);
            add_inverse_dct(&block, &mut results[2], 0, 5);
            assert_eq!(results[0], results[1], "{block:?}");
            assert_eq!(results[0], results[2], "{block:?}");
        }
    }
}
