//! The pixels of a macroblock: predicted from its neighbours before they are filtered, with the residuals added. Everything happens in a small
//! work area with the neighbours around, as in libwebp, from which the macroblock is copied to the frame.

use super::{
    Frame, MacroBlock,
    common::{ChromaMode, IntraMode, LumaMode},
    reader::{BLOCK_LEN, FIRST_CHROMA_BLOCK, Residuals},
    transform,
};
use crate::prelude::*;

/// Of a row of the work area, which holds luma above, and U and V next to each other below.
pub(super) const STRIDE: usize = 32;
pub(super) const LUMA_AT: usize = STRIDE + 8;
const U_AT: usize = LUMA_AT + 17 * STRIDE;
const V_AT: usize = U_AT + 16;
const LUMA_PAIRS: usize = 8;
const AREA_LEN: usize = (17 + 9) * STRIDE;
/// What the neighbours above and to the left of the picture count as.
const ABOVE_PICTURE: u8 = 127;
const LEFT_OF_PICTURE: u8 = 129;

/// The last row of a macroblock, for the one below.
#[derive(Clone, Copy)]
struct Bottom {
    y: [u8; 16],
    u: [u8; 8],
    v: [u8; 8],
}

pub(super) struct Reconstruction {
    area: [u8; AREA_LEN],
    bottoms: Vec<Bottom>,
}

impl Reconstruction {
    pub(super) fn new(columns: usize) -> Self {
        let bottom = Bottom {
            y: [ABOVE_PICTURE; 16],
            u: [ABOVE_PICTURE; 8],
            v: [ABOVE_PICTURE; 8],
        };
        Self {
            area: [0; AREA_LEN],
            bottoms: vec![bottom; columns],
        }
    }

    pub(super) fn macroblock(&mut self, (mbx, mby): (usize, usize), mb: &MacroBlock, residuals: &Residuals, frame: &mut Frame) {
        self.put_neighbours(mbx, mby);
        let area = &mut self.area;
        if mb.luma_mode == LumaMode::B {
            for (i, &mode) in mb.bpred.iter().enumerate() {
                let at = LUMA_AT + i / 4 * 4 * STRIDE + i % 4 * 4;
                predict_4x4(area, at, mode);
                if residuals.filled >> i & 1 != 0 {
                    transform::add_transformed(area, &residuals.blocks[i], 0, at, STRIDE);
                }
            }
        } else {
            let edges = (mby > 0, mbx > 0);
            match mb.luma_mode {
                LumaMode::V => predict_vertical::<16>(area, LUMA_AT),
                LumaMode::H => predict_horizontal::<16>(area, LUMA_AT),
                LumaMode::TM => predict_true_motion::<16>(area, LUMA_AT),
                LumaMode::DC | LumaMode::B => predict_dc::<16>(area, LUMA_AT, edges),
            }
            for (row, blocks) in residuals.blocks[..FIRST_CHROMA_BLOCK].as_chunks().0.iter().enumerate() {
                let of = |mask: u32| mask >> (4 * row) & 0xF;
                let masks = (of(residuals.detailed), of(residuals.filled));
                add_blocks(area, LUMA_AT + row * 4 * STRIDE, LUMA_PAIRS, blocks.each_ref(), masks);
            }
        }
        for at in [U_AT, V_AT] {
            match mb.chroma_mode {
                ChromaMode::DC => predict_dc::<8>(area, at, (mby > 0, mbx > 0)),
                ChromaMode::V => predict_vertical::<8>(area, at),
                ChromaMode::H => predict_horizontal::<8>(area, at),
                ChromaMode::TM => predict_true_motion::<8>(area, at),
            }
        }
        for row in 0..2 {
            let index = |i: usize| FIRST_CHROMA_BLOCK + 2 * row + i;
            let [a, b, c, d] = [index(0), index(1), index(4), index(5)];
            let of = |mask: u32| (mask >> a & 3) | (mask >> c & 3) << 2;
            add_blocks(
                area,
                U_AT + row * 4 * STRIDE,
                V_AT - U_AT,
                [a, b, c, d].map(|i| &residuals.blocks[i]),
                (of(residuals.detailed), of(residuals.filled)),
            );
        }
        self.store(mbx, frame);
    }

    fn put_neighbours(&mut self, mbx: usize, mby: usize) {
        let area = &mut self.area;
        if mbx == 0 {
            for y in 0..16 {
                area[LUMA_AT + y * STRIDE - 1] = LEFT_OF_PICTURE;
            }
            for y in 0..8 {
                area[U_AT + y * STRIDE - 1] = LEFT_OF_PICTURE;
                area[V_AT + y * STRIDE - 1] = LEFT_OF_PICTURE;
            }
            let corner = if mby == 0 { ABOVE_PICTURE } else { LEFT_OF_PICTURE };
            for at in [LUMA_AT, U_AT, V_AT] {
                area[at - STRIDE - 1] = corner;
            }
        } else {
            for y in 0..17 {
                area[LUMA_AT + y * STRIDE - STRIDE - 1] = area[LUMA_AT + y * STRIDE - STRIDE + 15];
            }
            for y in 0..9 {
                area[U_AT + y * STRIDE - STRIDE - 1] = area[U_AT + y * STRIDE - STRIDE + 7];
                area[V_AT + y * STRIDE - STRIDE - 1] = area[V_AT + y * STRIDE - STRIDE + 7];
            }
        }
        let above = &self.bottoms[mbx];
        area[LUMA_AT - STRIDE..][..16].copy_from_slice(&above.y);
        area[U_AT - STRIDE..][..8].copy_from_slice(&above.u);
        area[V_AT - STRIDE..][..8].copy_from_slice(&above.v);
        let corner = match self.bottoms.get(mbx + 1) {
            Some(next) => [next.y[0], next.y[1], next.y[2], next.y[3]],
            None => [above.y[15]; 4],
        };
        // the blocks at the right edge all take the pixels above the macroblock, as those next to them are not known yet
        for y in [0, 4, 8, 12] {
            area[LUMA_AT - STRIDE + y * STRIDE + 16..][..4].copy_from_slice(&corner);
        }
    }

    /// Into the second half of the window.
    fn store(&mut self, mbx: usize, frame: &mut Frame) {
        let area = &self.area;
        let columns = self.bottoms.len();
        let (width, chroma_width) = (16 * columns, 8 * columns);
        let luma = &mut frame.ybuf[16 * width + mbx * 16..];
        for (to, from) in luma.chunks_mut(width).zip(area[LUMA_AT..].chunks(STRIDE)).take(16) {
            to[..16].copy_from_slice(&from[..16]);
        }
        for (plane, at) in [(&mut frame.ubuf, U_AT), (&mut frame.vbuf, V_AT)] {
            let plane = &mut plane[8 * chroma_width + mbx * 8..];
            for (to, from) in plane.chunks_mut(chroma_width).zip(area[at..].chunks(STRIDE)).take(8) {
                to[..8].copy_from_slice(&from[..8]);
            }
        }
        let bottom = &mut self.bottoms[mbx];
        bottom.y.copy_from_slice(&area[LUMA_AT + 15 * STRIDE..][..16]);
        bottom.u.copy_from_slice(&area[U_AT + 7 * STRIDE..][..8]);
        bottom.v.copy_from_slice(&area[V_AT + 7 * STRIDE..][..8]);
    }
}

/// Adds the residuals of two pairs of blocks, the second one `second` pixels behind the first. Of the masks, the first has the blocks with more
/// than a DC, the second those with any.
fn add_blocks(
    area: &mut [u8; AREA_LEN],
    at: usize,
    second: usize,
    blocks: [&[i32; BLOCK_LEN]; 4],
    (detailed, filled): (u32, u32),
) {
    if filled == 0 {
        return;
    }
    #[cfg(target_arch = "x86_64")]
    if crate::cpu::cpu_has!("avx2")
        // SAFETY: AVX2 was detected on this processor.
        && unsafe { super::reconstruct_avx2::add_blocks(&mut area[at..], second, blocks, detailed != 0) }
    {
        return;
    }
    for (i, (block, column)) in blocks.into_iter().zip([0, 4, second, second + 4]).enumerate() {
        if filled >> i & 1 != 0 {
            transform::add_transformed(area, block, 0, at + column, STRIDE);
        }
    }
}

fn predict_vertical<const N: usize>(area: &mut [u8; AREA_LEN], at: usize) {
    let mut above = [0; N];
    above.copy_from_slice(&area[at - STRIDE..][..N]);
    for row in area[at..].chunks_mut(STRIDE).take(N) {
        row[..N].copy_from_slice(&above);
    }
}

fn predict_horizontal<const N: usize>(area: &mut [u8; AREA_LEN], at: usize) {
    for row in area[at - 1..].chunks_mut(STRIDE).take(N) {
        let left = row[0];
        row[1..=N].fill(left);
    }
}

fn predict_true_motion<const N: usize>(area: &mut [u8; AREA_LEN], at: usize) {
    let corner = i16::from(area[at - STRIDE - 1]);
    let mut above = [0i16; N];
    for (wide, &a) in above.iter_mut().zip(&area[at - STRIDE..][..N]) {
        *wide = i16::from(a) - corner;
    }
    for row in area[at - 1..].chunks_mut(STRIDE).take(N) {
        let left = i16::from(row[0]);
        for (out, &a) in row[1..=N].iter_mut().zip(&above) {
            *out = (left + a).clamp(0, 255) as u8;
        }
    }
}

fn predict_dc<const N: usize>(area: &mut [u8; AREA_LEN], at: usize, (has_above, has_left): (bool, bool)) {
    let above = || area[at - STRIDE..][..N].iter().map(|&p| u32::from(p)).sum::<u32>();
    let left = || (0..N).map(|y| u32::from(area[at + y * STRIDE - 1])).sum::<u32>();
    let bits = N.trailing_zeros();
    let average = |sum: u32, bits: u32| (sum + (1 << bits >> 1)) >> bits;
    let value = match (has_above, has_left) {
        (true, true) => average(above() + left(), bits + 1),
        (true, false) => average(above(), bits),
        (false, true) => average(left(), bits),
        (false, false) => 128,
    };
    for row in area[at..].chunks_mut(STRIDE).take(N) {
        row[..N].fill(value as u8);
    }
}

const LOW_BITS: u64 = 0x7F7F_7F7F_7F7F_7F7F;

/// The rounded average of each pair of bytes.
fn average2(a: u64, b: u64) -> u64 {
    (a | b) - ((a ^ b) >> 1 & LOW_BITS)
}

/// `(a + 2 * b + c + 2) / 4` of each byte.
fn average3(a: u64, b: u64, c: u64) -> u64 {
    average2((a & c) + ((a ^ c) >> 1 & LOW_BITS), b)
}

const EACH_BYTE: u64 = 0x0101_0101_0101_0101;

/// Predicts one of the 16 blocks of a macroblock. The bytes of a word are neighbours with the first one lowest.
fn predict_4x4(area: &mut [u8; AREA_LEN], at: usize, mode: IntraMode) {
    // in the halves that the blocks above were written in: a load over both would wait for the writes
    let half = |from: usize| {
        let mut bytes = [0; 4];
        bytes.copy_from_slice(&area[from..][..4]);
        u64::from(u32::from_le_bytes(bytes))
    };
    let above = half(at - STRIDE) | half(at - STRIDE + 4) << 32;
    let corner = u64::from(area[at - STRIDE - 1]) | above << 8;
    let left = |y: usize| u64::from(area[at + y * STRIDE - 1]);
    let rows: [u32; 4] = match mode {
        IntraMode::DC => {
            let above: u64 = (0..4).map(|x| above >> (8 * x) & 0xFF).sum();
            let sum = above + left(0) + left(1) + left(2) + left(3);
            [((sum + 4 >> 3) * EACH_BYTE) as u32; 4]
        }
        IntraMode::TM => return predict_true_motion::<4>(area, at),
        IntraMode::VE => [average3(corner, above, above >> 8) as u32; 4],
        IntraMode::HE => {
            let down = corner & 0xFF | left(0) << 8 | left(1) << 16 | left(2) << 24 | left(3) << 32 | left(3) << 40;
            let rows = average3(down, down >> 8, down >> 16);
            core::array::from_fn(|y| ((rows >> (8 * y) & 0xFF) * EACH_BYTE) as u32)
        }
        IntraMode::LD => {
            let last = above >> 56 << 56;
            let line = average3(above, above >> 8 | last, above >> 16 | last | last >> 8);
            core::array::from_fn(|y| (line >> (8 * y)) as u32)
        }
        IntraMode::RD | IntraMode::VR | IntraMode::HD => {
            // from the lowest pixel on the left over the corner to the last one above
            let up = left(3) | left(2) << 8 | left(1) << 16 | left(0) << 24;
            let edge = up | corner << 32;
            let shifted = edge >> 8 | (corner >> 32 & 0xFF) << 56;
            let smooth = average3(edge, shifted, edge >> 16 | (corner >> 32 & 0xFF) << 48);
            match mode {
                IntraMode::RD => core::array::from_fn(|y| (smooth >> (8 * (3 - y))) as u32),
                IntraMode::VR => {
                    let (even, odd) = ((average2(edge, shifted) >> 32) as u32, (smooth >> 24) as u32);
                    let (e2, e3) = ((smooth >> 16 & 0xFF) as u32, (smooth >> 8 & 0xFF) as u32);
                    [even, odd, even << 8 | e2, odd << 8 | e3]
                }
                _ => {
                    // pairs of both averages going up the left side, then only the smooth ones
                    let pairs = average2(edge, shifted);
                    let pair = |i: u32| (pairs >> (8 * i) & 0xFF) as u32 | ((smooth >> (8 * i) & 0xFF) as u32) << 8;
                    let top = (smooth >> 32) as u32 & 0xFFFF;
                    [pair(3) | top << 16, pair(2) | pair(3) << 16, pair(1) | pair(2) << 16, pair(0) | pair(1) << 16]
                }
            }
        }
        IntraMode::VL => {
            let even = average2(above, above >> 8);
            let odd = average3(above, above >> 8, above >> 16);
            let byte = |line: u64, i: u32| (line >> (8 * i) & 0xFF) as u32;
            [
                even as u32,
                odd as u32,
                (even >> 8) as u32 & 0xFF_FFFF | byte(odd, 4) << 24,
                (odd >> 8) as u32 & 0xFF_FFFF | byte(odd, 5) << 24,
            ]
        }
        IntraMode::HU => {
            let down = left(0) | left(1) << 8 | left(2) << 16 | left(3) << 24 | left(3) << 32;
            let (even, odd) = (average2(down, down >> 8), average3(down, down >> 8, down >> 16));
            let byte = |line: u64, i: u32| (line >> (8 * i) & 0xFF) as u32;
            let pair = |i: u32| byte(even, i) | byte(odd, i) << 8;
            let last = (left(3) * 0x0101) as u32;
            [pair(0) | pair(1) << 16, pair(1) | pair(2) << 16, pair(2) | last << 16, last | last << 16]
        }
    };
    for (row, pixels) in area[at..].chunks_mut(STRIDE).zip(rows) {
        row[..4].copy_from_slice(&pixels.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::{super::prediction, *};

    fn area(seed: u32) -> [u8; AREA_LEN] {
        let mut state = seed.wrapping_mul(2_654_435_761) | 1;
        core::array::from_fn(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state >> 8) as u8
        })
    }

    #[test]
    fn blocks_of_4x4_are_predicted_like_by_the_encoder() {
        type Predict = fn(&mut [u8], usize, usize, usize);
        let modes: [(IntraMode, Predict); 10] = [
            (IntraMode::TM, |a, x, y, s| prediction::predict_tmpred(a, 4, x, y, s)),
            (IntraMode::DC, prediction::predict_bdcpred),
            (IntraMode::VE, prediction::predict_bvepred),
            (IntraMode::HE, prediction::predict_bhepred),
            (IntraMode::LD, prediction::predict_bldpred),
            (IntraMode::RD, prediction::predict_brdpred),
            (IntraMode::VR, prediction::predict_bvrpred),
            (IntraMode::VL, prediction::predict_bvlpred),
            (IntraMode::HD, prediction::predict_bhdpred),
            (IntraMode::HU, prediction::predict_bhupred),
        ];
        for seed in 0..50 {
            for (mode, predict) in modes {
                let (mut now, mut reference) = (area(seed), area(seed));
                predict_4x4(&mut now, LUMA_AT + 4 * STRIDE + 4, mode);
                predict(&mut reference, LUMA_AT % STRIDE + 4, LUMA_AT / STRIDE + 4, STRIDE);
                assert!(now == reference, "{mode:?}");
            }
        }
    }

    #[test]
    fn four_blocks_are_added_like_one_after_the_other() {
        for seed in 0..300 {
            let noise = area(seed);
            let limit = [20, 400, 2047, 9000][seed as usize % 4];
            let blocks: [[i32; BLOCK_LEN]; 4] = core::array::from_fn(|b| {
                core::array::from_fn(|i| {
                    let value = i32::from(noise[b * 16 + i]) * 256 + i32::from(noise[100 + b * 16 + i]);
                    let is_used = seed % 3 == 0 || i == 0;
                    if is_used { value % (2 * limit + 1) - limit } else { 0 }
                })
            });
            let (mut now, mut reference) = (noise, noise);
            let detailed = if seed % 3 == 0 { 0xF } else { 0 };
            add_blocks(&mut now, U_AT, 16, blocks.each_ref(), (detailed, 0xF));
            for (block, x) in blocks.iter().zip([0, 4, 16, 20]) {
                let mut residue = *block;
                transform::idct4x4_scalar(&mut residue);
                prediction::add_residue(&mut reference, &residue, 0, U_AT + x, STRIDE);
            }
            assert!(now == reference, "seed {seed}");
        }
    }
}
