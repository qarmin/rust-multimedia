//! Vectors of whole numbers whose sizes add up to a given sum, all of which are numbered: RFC 6716, section 4.3.4.2.
#![expect(
    clippy::indexing_slicing,
    reason = "the table holds all sizes whose vectors can be counted with 32 bits"
)]

use super::super::range::RangeDecoder;

/// A band of 20 ms has at most as many lines, and one more is needed.
const LONGEST: usize = 178;
const SHORTEST: usize = 15;

/// Sums of the table that has a row for every length.
const FEW: usize = 16;

/// How many vectors with a positive first number there are, by length and sum. Both can be exchanged, and the smaller one always is below `SHORTEST`. Numbers that need more than 32 bits are never used.
static POSITIVE: [[u32; LONGEST]; SHORTEST] = count();

/// The same for small sums, where all sums of a length lie next to each other.
static POSITIVE_FEW: [[u32; FEW]; LONGEST] = {
    let all = count();
    let mut table = [[u32::MAX; FEW]; LONGEST];
    let mut len = 0;
    while len < LONGEST {
        let mut sum = 0;
        while sum < FEW {
            if len < SHORTEST {
                table[len][sum] = all[len][sum];
            } else if sum < SHORTEST {
                table[len][sum] = all[sum][len];
            }
            sum += 1;
        }
        len += 1;
    }
    table
};

const fn count() -> [[u32; LONGEST]; SHORTEST] {
    let mut table = [[0_u32; LONGEST]; SHORTEST];
    let mut row = 1;
    while row < SHORTEST {
        let mut column = 1;
        while column < LONGEST {
            table[row][column] = if row == 1 || column == 1 {
                1
            } else {
                table[row - 1][column]
                    .wrapping_add(table[row][column - 1])
                    .wrapping_add(table[row - 1][column - 1])
            };
            column += 1;
        }
        row += 1;
    }
    table
}

#[inline]
fn positive(len: usize, sum: usize) -> u32 {
    POSITIVE[len.min(sum)][len.max(sum)]
}

/// Reads such a vector into `out`, which has two places or more, and returns the sum of its squares.
#[inline]
pub(super) fn read(range: &mut RangeDecoder<'_>, sum: usize, out: &mut [f32]) -> f32 {
    let all = positive(out.len(), sum).wrapping_add(positive(out.len(), sum + 1));
    let mut index = range.number(all);
    let mut left = sum;
    let mut squares = 0;
    let Some((out, last)) = out.split_last_chunk_mut::<2>() else {
        return 1.0;
    };
    let mut values = out.iter_mut();
    while left + 1 >= FEW
        && let Some(value) = values.next()
    {
        *value = one(&POSITIVE[values.len() + 3], &mut index, &mut left, &mut squares);
    }
    let counts = &POSITIVE_FEW[3..values.len() + 3];
    for (value, counts) in values.zip(counts.iter().rev()) {
        // Most numbers are zero.
        let place = index.wrapping_sub(counts[left]);
        if place < counts[left + 1].wrapping_sub(counts[left]) {
            index = place;
            *value = 0.0;
        } else {
            *value = one(counts, &mut index, &mut left, &mut squares);
        }
    }
    // There are `2 * sum - 1` vectors of two numbers with a positive first one, and a single number only has a sign.
    let not_negative = 2 * left as u32 + 1;
    let is_negative = index >= not_negative;
    index -= if is_negative { not_negative } else { 0 };
    let rest = index.div_ceil(2);
    index -= (2 * rest).saturating_sub(1);
    let rest = rest as usize;
    let size = left - rest;
    *last = [signed(size, is_negative), signed(rest, index > 0)];
    (squares + size * size + rest * rest) as f32
}

/// The first number of a vector. `left` is the sum of the numbers and becomes that of the others.
#[inline(always)]
fn one(counts: &[u32], index: &mut u32, left: &mut usize, squares: &mut usize) -> f32 {
    let not_negative = counts[*left + 1];
    let is_negative = *index >= not_negative;
    *index -= if is_negative { not_negative } else { 0 };
    let mut rest = *left;
    while counts[rest] > *index {
        rest -= 1;
    }
    *index -= counts[rest];
    let size = *left - rest;
    *left = rest;
    *squares += size * size;
    signed(size, is_negative)
}

#[inline(always)]
fn signed(size: usize, is_negative: bool) -> f32 {
    f32::from_bits((size as f32).to_bits() | u32::from(is_negative) << 31)
}
