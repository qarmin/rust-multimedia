//! Vectors of whole numbers whose sizes add up to a given sum, all of which are numbered: RFC 6716, section 4.3.4.2.
#![expect(
    clippy::indexing_slicing,
    reason = "the table holds all sizes whose vectors can be counted with 32 bits"
)]

use super::super::range::RangeDecoder;

/// A band of 20 ms has at most as many lines, and one more is needed.
const LONGEST: usize = 178;
const SHORTEST: usize = 15;

/// How many vectors with a positive first number there are, by length and sum. Both can be exchanged, and the smaller one always is below `SHORTEST`. Numbers that need more than 32 bits are never used.
static POSITIVE: [[u32; LONGEST]; SHORTEST] = count();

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

/// Reads such a vector into `out` and returns the sum of its squares.
pub(super) fn read(range: &mut RangeDecoder<'_>, sum: usize, out: &mut [f32]) -> f32 {
    let all = positive(out.len(), sum).wrapping_add(positive(out.len(), sum + 1));
    let mut index = range.number(all);
    let mut left = sum;
    let mut squares = 0;
    let lens = (1..=out.len()).rev();
    for (value, len) in out.iter_mut().zip(lens) {
        if left == 0 {
            *value = 0.0;
            continue;
        }
        let not_negative = positive(len, left + 1);
        let is_negative = index >= not_negative;
        if is_negative {
            index -= not_negative;
        }
        let mut rest = left;
        while positive(len, rest) > index {
            rest -= 1;
        }
        index -= positive(len, rest);
        let size = left - rest;
        left = rest;
        squares += size * size;
        *value = if is_negative { -(size as f32) } else { size as f32 };
    }
    squares as f32
}
