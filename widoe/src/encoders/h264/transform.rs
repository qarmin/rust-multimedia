//! The 4x4 integer transform, the Hadamard transforms of the DC levels and the quantisation of ITU-T H.264, with the
//! inverse exactly as a decoder does it, so that the reconstruction is the picture that is predicted from.

use super::tables::small::ZIGZAG_4X4;

pub(super) const ZIGZAG: [usize; 16] = places(&ZIGZAG_4X4);

pub(super) const fn places<const N: usize>(scan: &[u8; N]) -> [usize; N] {
    let mut places = [0; N];
    let mut index = 0;
    while index < N {
        places[index] = scan[index] as usize;
        index += 1;
    }
    places
}

/// Norms of the forward transform against the inverse one by class: 4 along even and 5 along odd positions.
pub(super) const NORMS: [f64; 3] = [16.0, 25.0, 20.0];
/// Scale of the levels by `qp % 6` and class (8.5.9).
pub(super) const SCALES: [[i32; 3]; 6] = [
    [10, 16, 13],
    [11, 18, 14],
    [13, 20, 16],
    [14, 23, 18],
    [16, 25, 20],
    [18, 29, 23],
];
const FLAT_SCALE: i32 = 16;

const CHROMA_QP: [i32; 22] = [
    29, 30, 31, 32, 32, 33, 34, 34, 35, 35, 36, 36, 37, 37, 37, 38, 38, 38, 39, 39, 39, 39,
];
const CHROMA_QP_START: i32 = 30;

pub(super) const fn chroma_qp(qp: i32) -> i32 {
    if qp < CHROMA_QP_START {
        qp
    } else {
        CHROMA_QP[(qp - CHROMA_QP_START) as usize]
    }
}

/// 0 for positions that are even in both directions, 1 for those odd in both, 2 for the others.
pub(super) const CLASSES: [usize; 16] = [0, 2, 0, 2, 2, 1, 2, 1, 0, 2, 0, 2, 2, 1, 2, 1];

pub(super) fn forward(block: &[i32; 16]) -> [i32; 16] {
    let mut temp = [0; 16];
    for row in 0..4 {
        let [a, b, c, d] = [0, 1, 2, 3].map(|column| block[row * 4 + column]);
        let (s0, s1, d0, d1) = (a + d, b + c, a - d, b - c);
        temp[row * 4] = s0 + s1;
        temp[row * 4 + 1] = 2 * d0 + d1;
        temp[row * 4 + 2] = s0 - s1;
        temp[row * 4 + 3] = d0 - 2 * d1;
    }
    let mut out = [0; 16];
    for column in 0..4 {
        let [a, b, c, d] = [0, 1, 2, 3].map(|row| temp[row * 4 + column]);
        let (s0, s1, d0, d1) = (a + d, b + c, a - d, b - c);
        out[column] = s0 + s1;
        out[4 + column] = 2 * d0 + d1;
        out[8 + column] = s0 - s1;
        out[12 + column] = d0 - 2 * d1;
    }
    out
}

/// Residual samples of dequantised coefficients.
pub(super) fn inverse(coefficients: &[i32; 16]) -> [i32; 16] {
    let mut temp = [0; 16];
    for row in 0..4 {
        let [d0, d1, d2, d3] = [0, 1, 2, 3].map(|column| coefficients[row * 4 + column]);
        let (e0, e1, e2, e3) = (d0 + d2, d0 - d2, (d1 >> 1) - d3, d1 + (d3 >> 1));
        temp[row * 4] = e0 + e3;
        temp[row * 4 + 1] = e1 + e2;
        temp[row * 4 + 2] = e1 - e2;
        temp[row * 4 + 3] = e0 - e3;
    }
    let mut out = [0; 16];
    for column in 0..4 {
        let [d0, d1, d2, d3] = [0, 1, 2, 3].map(|row| temp[row * 4 + column]);
        let (e0, e1, e2, e3) = (d0 + d2, d0 - d2, (d1 >> 1) - d3, d1 + (d3 >> 1));
        out[column] = (e0 + e3 + 32) >> 6;
        out[4 + column] = (e1 + e2 + 32) >> 6;
        out[8 + column] = (e1 - e2 + 32) >> 6;
        out[12 + column] = (e0 - e3 + 32) >> 6;
    }
    out
}

/// Back to the scale of the transform; the position 0 stays as it is when it comes from a separate DC path (`first` is 1).
pub(super) fn dequantize(levels: &[i32; 16], qp: i32, first: usize) -> [i32; 16] {
    let scales = &SCALES[(qp % 6) as usize];
    let mut out: [i32; 16] = std::array::from_fn(|position| (levels[position] * scales[CLASSES[position]]) << (qp / 6));
    if first > 0 {
        out[0] = levels[0];
    }
    out
}

pub(super) fn hadamard4(input: &[i32; 16]) -> [i32; 16] {
    let pass = |values: [i32; 4]| {
        let [a, b, c, d] = values;
        [a + b + c + d, a + b - c - d, a - b - c + d, a - b + c - d]
    };
    let mut temp = [0; 16];
    for row in 0..4 {
        let out = pass([0, 1, 2, 3].map(|column| input[row * 4 + column]));
        temp[row * 4..row * 4 + 4].copy_from_slice(&out);
    }
    let mut out = [0; 16];
    for column in 0..4 {
        let values = pass([0, 1, 2, 3].map(|row| temp[row * 4 + column]));
        for row in 0..4 {
            out[row * 4 + column] = values[row];
        }
    }
    out
}

pub(super) fn dequantize_luma_dc(levels: &[i32; 16], qp: i32) -> [i32; 16] {
    let scale = SCALES[(qp % 6) as usize][0] * FLAT_SCALE;
    hadamard4(levels).map(|value| {
        if qp >= 36 {
            (value * scale) << (qp / 6 - 6)
        } else {
            (value * scale + (1 << (5 - qp / 6))) >> (6 - qp / 6)
        }
    })
}

pub(super) fn hadamard2(input: &[i32; 4]) -> [i32; 4] {
    let [a, b, c, d] = *input;
    [a + b + c + d, a - b + c - d, a + b - c - d, a - b - c + d]
}

pub(super) fn dequantize_chroma_dc(levels: &[i32; 4], qp: i32) -> [i32; 4] {
    let scale = SCALES[(qp % 6) as usize][0] * FLAT_SCALE;
    hadamard2(levels).map(|value| ((value * scale) << (qp / 6)) >> 5)
}
