//! The 8x8 integer transform of the High profile (8.5.12 of ITU-T H.264) with its quantisation and the scan of its levels.

use wide::i32x8;

use super::{tables::small::ZIGZAG_8X8, transform::places};

/// Position in the block (row * 8 + column) of every level in the order of the bit stream.
pub(super) const ZIGZAG8: [usize; 64] = places(&ZIGZAG_8X8);

const SIDE: usize = 8;
/// The weight of every position when no scaling matrix is sent, which the level scale of 8x8 blocks contains.
const FLAT_WEIGHT: i32 = 16;
const DEQUANT_SHIFT: i32 = 6;
/// Squared lengths of the base functions by the position modulo 4.
const LENGTHS: [f64; 4] = [8.0, 9.03125, 5.0, 9.03125];
/// Level scale of the dequantisation (8.5.9) by `qp % 6` and the class of the position.
const LEVEL_SCALE: [[i32; 6]; 6] = [
    [20, 18, 32, 19, 25, 24],
    [22, 19, 35, 21, 28, 26],
    [26, 23, 42, 24, 33, 31],
    [28, 25, 45, 26, 35, 33],
    [32, 28, 51, 30, 40, 38],
    [36, 32, 58, 34, 46, 43],
];
/// Class of the level scale by the row and the column modulo 4.
const SCALE_CLASS: [usize; 16] = [0, 3, 4, 3, 3, 1, 5, 1, 4, 5, 2, 5, 3, 1, 5, 1];

pub(super) const fn position(index: usize) -> usize {
    (index / SIDE % 4) * 4 + index % 4
}

/// Squared length of the base function of a position.
pub(super) const fn norm(position: usize) -> f64 {
    LENGTHS[position / 4] * LENGTHS[position % 4]
}

pub(super) const fn level_scale(rest: usize, position: usize) -> i32 {
    LEVEL_SCALE[rest][SCALE_CLASS[position]]
}

const EIGHTHS: i32 = 3;

/// Products of eight rows of samples with the base functions of the inverse transform.
fn forward_lines(samples: [i32x8; SIDE]) -> [i32x8; SIDE] {
    let sums: [i32x8; 4] = std::array::from_fn(|index| samples[index] + samples[SIDE - 1 - index]);
    let [a, b, c, d] = std::array::from_fn(|index| samples[index] - samples[SIDE - 1 - index]);
    let (outer, inner) = (sums[0] + sums[3], sums[1] + sums[2]);
    let (outer_gap, inner_gap) = (sums[0] - sums[3], sums[1] - sums[2]);
    // the odd base functions have the weights 12, 10, 6 and 3 eighths in different orders and signs
    let three = |value: i32x8| value + (value << 1);
    let ten = |value: i32x8| (value << 3) + (value << 1);
    let (a3, b3, c3, d3) = (three(a), three(b), three(c), three(d));
    let odd = [
        (a3 << 2) + ten(b) + (c3 << 1) + d3,
        ten(a) - b3 - (c3 << 2) - (d3 << 1),
        (a3 << 1) - (b3 << 2) + c3 + ten(d),
        a3 - (b3 << 1) + ten(c) - (d3 << 2),
    ]
    .map(|product| product >> EIGHTHS);
    [
        outer + inner,
        odd[0],
        outer_gap + (inner_gap >> 1),
        odd[1],
        outer - inner,
        odd[2],
        (outer_gap >> 1) - inner_gap,
        odd[3],
    ]
}

/// 8.5.13 for eight lines at once.
fn inverse_lines(levels: [i32x8; SIDE]) -> [i32x8; SIDE] {
    let half_more = |value: i32x8| value + (value >> 1);
    let [c0, c1, c2, c3, c4, c5, c6, c7] = levels;
    let (sum, gap) = (c0 + c4, c0 - c4);
    let (wide, narrow) = (c2 + (c6 >> 1), (c2 >> 1) - c6);
    let even = [sum + wide, gap + narrow, gap - narrow, sum - wide];
    let first = c5 - c3 - half_more(c7);
    let second = c1 + c7 - half_more(c3);
    let third = c7 - c1 + half_more(c5);
    let fourth = c3 + c5 + half_more(c1);
    let odd = [
        fourth - (first >> 2),
        (second >> 2) - third,
        second + (third >> 2),
        first + (fourth >> 2),
    ];
    std::array::from_fn(|index| {
        if index < SIDE / 2 {
            even[index] + odd[index]
        } else {
            even[SIDE - 1 - index] - odd[SIDE - 1 - index]
        }
    })
}

/// Transforms the rows, then the columns of a block.
#[inline]
fn both_ways(block: &[i32; 64], lines: impl Fn([i32x8; SIDE]) -> [i32x8; SIDE]) -> [i32; 64] {
    let rows = block.as_chunks::<SIDE>().0;
    let rows: [i32x8; SIDE] = std::array::from_fn(|y| i32x8::from(rows[y]));
    let columns = lines(i32x8::transpose(rows));
    let rows = lines(i32x8::transpose(columns));
    let mut out = [0; 64];
    for (to, row) in out.as_chunks_mut::<SIDE>().0.iter_mut().zip(rows) {
        *to = row.to_array();
    }
    out
}

/// The transform of a block of differences, positions as row * 8 + column.
pub(super) fn forward8(block: &[i32; 64]) -> [i32; 64] {
    both_ways(block, forward_lines)
}

/// What a decoder makes of the restored coefficients, including the rounding and the shift by 6.
pub(super) fn inverse8(coefficients: &[i32; 64]) -> [i32; 64] {
    let mut shifted = *coefficients;
    shifted[0] += 32;
    both_ways(&shifted, inverse_lines).map(|value| value >> 6)
}

pub(super) fn dequantize8(levels: &[i32; 64], qp: i32) -> [i32; 64] {
    let scales = &LEVEL_SCALE[(qp % 6) as usize];
    let per = qp / 6;
    std::array::from_fn(|index| {
        let scaled = levels[index] * scales[SCALE_CLASS[position(index)]] * FLAT_WEIGHT;
        if per >= DEQUANT_SHIFT {
            scaled << (per - DEQUANT_SHIFT)
        } else {
            (scaled + (1 << (DEQUANT_SHIFT - per - 1))) >> (DEQUANT_SHIFT - per)
        }
    })
}
