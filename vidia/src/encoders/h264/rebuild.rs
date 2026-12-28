//! The pictures a decoder makes of quantised levels.

use super::{
    picture::{CHROMA_MB, MB, Samples},
    syntax::{AC_LEVELS, BLOCKS, CHROMA_BLOCKS, Macroblock, block_position},
    transform::{ZIGZAG, chroma_qp, dequantize, dequantize_chroma_dc, dequantize_luma_dc, inverse},
    transform8::{ZIGZAG8, dequantize8, inverse8},
};

const BLOCK: usize = 4;
const BLOCK8: usize = 8;

/// Levels in the order of the block; `first` is 1 for blocks without their DC.
fn unscan<const N: usize>(levels: &[i16], scan: &[usize; N], first: usize) -> [i32; N] {
    let mut out = [0; N];
    for (&level, &position) in levels.iter().zip(&scan[first..]) {
        out[position] = i32::from(level);
    }
    out
}

/// Adds a square of `side` differences to the samples from `at` on.
fn add(samples: &mut [u8], stride: usize, at: usize, side: usize, residual: &[i32]) {
    for (row, differences) in samples[at..].chunks_mut(stride).zip(residual.chunks_exact(side)) {
        for (sample, difference) in row.iter_mut().zip(differences) {
            *sample = (i32::from(*sample) + difference).clamp(0, 255) as u8;
        }
    }
}

pub(super) fn add_block4(samples: &mut [u8], stride: usize, at: usize, levels: &[i16], qp: i32) {
    if levels.iter().any(|&level| level != 0) {
        let residual = inverse(&dequantize(&unscan(levels, &ZIGZAG, 0), qp, 0));
        add(samples, stride, at, BLOCK, &residual);
    }
}

pub(super) fn add_block8(samples: &mut [u8], stride: usize, at: usize, levels: &[i16], qp: i32) {
    if levels.iter().any(|&level| level != 0) {
        let residual = inverse8(&dequantize8(&unscan(levels, &ZIGZAG8, 0), qp));
        add(samples, stride, at, BLOCK8, &residual);
    }
}

fn add_block_with_dc(samples: &mut [u8], stride: usize, at: usize, levels: &[i16], dc: i32, qp: i32) {
    let mut coefficients = unscan(&levels[..AC_LEVELS], &ZIGZAG, 1);
    coefficients[0] = dc;
    if coefficients.iter().any(|&value| value != 0) {
        add(samples, stride, at, BLOCK, &inverse(&dequantize(&coefficients, qp, 1)));
    }
}

/// Adds the luma of a macroblock that is predicted as a whole.
pub(super) fn add_luma(samples: &mut [u8; MB * MB], mb: &Macroblock, qp: i32) {
    if mb.is_intra16() {
        let dc = dequantize_luma_dc(&unscan(&mb.levels.luma_dc, &ZIGZAG, 0), qp);
        for (index, levels) in mb.levels.luma.as_chunks::<16>().0.iter().enumerate() {
            let (bx, by) = block_position(index);
            let at = (by * MB + bx) * BLOCK;
            add_block_with_dc(samples, MB, at, levels, dc[by * BLOCKS + bx], qp);
        }
    } else if mb.transform8 {
        for (quadrant, levels) in mb.levels.luma.as_chunks::<64>().0.iter().enumerate() {
            add_block8(samples, MB, (quadrant / 2 * MB + quadrant % 2) * BLOCK8, levels, qp);
        }
    } else {
        for (index, levels) in mb.levels.luma.as_chunks::<16>().0.iter().enumerate() {
            let (bx, by) = block_position(index);
            add_block4(samples, MB, (by * MB + bx) * BLOCK, levels, qp);
        }
    }
}

pub(super) fn add_chroma(samples: &mut Samples, mb: &Macroblock, qp: i32) {
    if mb.cbp >> 4 == 0 {
        return;
    }
    let qp = chroma_qp(qp);
    for (plane, samples) in samples.chroma.iter_mut().enumerate() {
        let dc = dequantize_chroma_dc(&mb.levels.chroma_dc[plane].map(i32::from), qp);
        for (raster, levels) in mb.levels.chroma[plane].iter().enumerate() {
            let at = (raster / CHROMA_BLOCKS * CHROMA_MB + raster % CHROMA_BLOCKS) * BLOCK;
            add_block_with_dc(samples, CHROMA_MB, at, levels, dc[raster], qp);
        }
    }
}
