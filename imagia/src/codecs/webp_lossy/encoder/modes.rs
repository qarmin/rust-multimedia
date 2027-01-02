//! Rate distortion choice of the prediction modes of a macroblock.

use crate::prelude::*;

use super::{ChromaPlane, MacroblockInfo, Vp8Encoder, predict_subblock};
use super::rate::Steps;
use super::subblocks::{Samples, predictions};
use crate::codecs::webp_lossy::arithmetic_encoder::tree_decisions;
use crate::codecs::webp_lossy::common::*;
use crate::codecs::webp_lossy::prediction::*;
use crate::codecs::webp_lossy::transform;
use crate::codecs::webp_lossy::support::Write;
use crate::sync::OnceLock;

/// Squared error of the luma samples that one bit is worth, in squared quantiser steps.
const LAMBDA_SCALE: f64 = 0.028;
/// Share of it for chroma: a sample covers four pixels.
const CHROMA_LAMBDA_SHARE: f64 = 0.3;
/// Subblock modes that are coded to compare them, the ones with the smallest error of the prediction.
const SUBBLOCK_TRIALS: usize = 4;
/// The same for the pass that only counts tokens.
const DRAFT_SUBBLOCK_TRIALS: usize = 1;
const LUMA_MODES: [LumaMode; 4] = [LumaMode::DC, LumaMode::V, LumaMode::H, LumaMode::TM];
const CHROMA_MODES: [ChromaMode; 4] = [ChromaMode::DC, ChromaMode::V, ChromaMode::H, ChromaMode::TM];
pub(super) const SUBBLOCK_MODES: [IntraMode; 10] = [
    IntraMode::DC,
    IntraMode::TM,
    IntraMode::VE,
    IntraMode::HE,
    IntraMode::LD,
    IntraMode::RD,
    IntraMode::VR,
    IntraMode::VL,
    IntraMode::HD,
    IntraMode::HU,
];

fn tree_bits(tree: &[i8], probs: &[u8], value: i8) -> f64 {
    tree_decisions(tree, value, 0)
        .map(|(bit, index)| {
            let p = f64::from(probs[index]) / 256.0;
            -if bit { 1.0 - p } else { p }.log2()
        })
        .sum()
}

/// Bits of the modes of whole macroblocks, by their values.
pub(super) struct ModeBits {
    luma: [f64; LUMA_MODES.len() + 1],
    chroma: [f64; CHROMA_MODES.len()],
}

impl ModeBits {
    pub(super) fn new() -> Self {
        Self {
            luma: core::array::from_fn(|mode| tree_bits(&KEYFRAME_YMODE_TREE, &KEYFRAME_YMODE_PROBS, mode as i8)),
            chroma: core::array::from_fn(|mode| tree_bits(&KEYFRAME_UV_MODE_TREE, &KEYFRAME_UV_MODE_PROBS, mode as i8)),
        }
    }
}

/// Bits of every subblock mode given the modes above and to the left, indexed by the `IntraMode` values.
fn subblock_mode_bits() -> &'static [[[f64; SUBBLOCK_MODES.len()]; SUBBLOCK_MODES.len()]; SUBBLOCK_MODES.len()] {
    static TABLE: OnceLock<[[[f64; SUBBLOCK_MODES.len()]; SUBBLOCK_MODES.len()]; SUBBLOCK_MODES.len()]> = OnceLock::new();
    TABLE.get_or_init(|| {
        core::array::from_fn(|top| {
            core::array::from_fn(|left| {
                core::array::from_fn(|mode| {
                    tree_bits(&KEYFRAME_BPRED_MODE_TREE, &KEYFRAME_BPRED_MODE_PROBS[top][left], mode as i8)
                })
            })
        })
    })
}

/// Squared error of a prediction with `residue` added.
#[inline(always)]
fn samples_error(predicted: &Samples, residue: &[i32; 16], source: &Samples) -> u32 {
    let mut error = 0;
    for ((&p, &r), &s) in predicted.iter().zip(residue).zip(source) {
        error += ((i32::from(p) + r).clamp(0, 255) - i32::from(s)).pow(2) as u32;
    }
    error
}

/// Squared error of a 4x4 block at `at` of `predicted` with `residue` added, against the block at `from` of `source`.
#[inline(always)]
fn block_error(
    (predicted, at, stride): (&[u8], usize, usize),
    residue: &[i32; 16],
    (source, from, width): (&[u8], usize, usize),
) -> u32 {
    let mut error = 0;
    for (y, residue) in residue.as_chunks::<4>().0.iter().enumerate() {
        let predicted = &predicted[at + y * stride..][..4];
        let source = &source[from + y * width..][..4];
        for ((&p, &r), &s) in predicted.iter().zip(residue).zip(source) {
            error += ((i32::from(p) + r).clamp(0, 255) - i32::from(s)).pow(2) as u32;
        }
    }
    error
}

/// Squared error of a predicted block of `N` by `N` samples with its border, whose rows are `stride` apart.
#[inline(always)]
fn plane_error<const N: usize>(predicted: &[u8], stride: usize, source: &[u8], width: usize) -> u32 {
    let mut error = 0;
    for y in 0..N {
        let predicted = &predicted[(y + 1) * stride + 1..][..N];
        for (&p, &s) in predicted.iter().zip(&source[y * width..][..N]) {
            error += (i32::from(p) - i32::from(s)).pow(2) as u32;
        }
    }
    error
}

/// The mode with the lowest error, the first one of equal errors.
#[inline(always)]
fn closest<M: Copy, const N: usize>(modes: [M; N], error: impl Fn(M) -> f64) -> M {
    let mut best = (f64::INFINITY, modes[0]);
    for mode in modes {
        let error = error(mode);
        if error < best.0 {
            best = (error, mode);
        }
    }
    best.1
}

impl<W: Write> Vp8Encoder<W> {
    fn lambda(&self) -> f64 {
        LAMBDA_SCALE * f64::from(self.segments[0].yac).powi(2)
    }

    #[inline(always)]
    pub(super) fn choose_macroblock_info(&self, mbx: usize, mby: usize) -> MacroblockInfo {
        let lambda = self.lambda();
        let (mut luma_mode, mut best);
        if self.drafting {
            luma_mode = closest(LUMA_MODES, |mode| self.luma16_error(mode, mbx, mby, lambda));
            best = self.luma16_cost(luma_mode, mbx, mby, lambda);
        } else {
            (luma_mode, best) = (LumaMode::DC, f64::MAX);
            for mode in LUMA_MODES {
                let cost = self.luma16_cost(mode, mbx, mby, lambda);
                if cost < best {
                    (luma_mode, best) = (mode, cost);
                }
            }
        }
        let luma_bpred = self.choose_subblock_modes(mbx, mby, lambda, best);
        if luma_bpred.is_some() {
            luma_mode = LumaMode::B;
        }
        let lambda = lambda * CHROMA_LAMBDA_SHARE;
        let mut chroma_mode = ChromaMode::DC;
        if self.drafting {
            chroma_mode = closest(CHROMA_MODES, |mode| self.chroma_error(mode, mbx, mby, lambda));
        } else {
            let mut best = f64::MAX;
            for mode in CHROMA_MODES {
                let cost = self.chroma_cost(mode, mbx, mby, lambda);
                if cost < best {
                    (chroma_mode, best) = (mode, cost);
                }
            }
        }
        MacroblockInfo {
            luma_mode,
            luma_bpred,
            chroma_mode,
            segment_id: None,
            coeffs_skipped: false,
        }
    }

    /// Error of the prediction alone with the price of the mode.
    #[inline(always)]
    fn luma16_error(&self, mode: LumaMode, mbx: usize, mby: usize, lambda: f64) -> f64 {
        let predicted = self.get_predicted_luma_block_16x16(mode, mbx, mby);
        let width = usize::from(self.macroblock_width) * 16;
        let error = plane_error::<16>(&predicted, LUMA_STRIDE, &self.frame.ybuf[mby * 16 * width + mbx * 16..], width);
        f64::from(error) + lambda * self.mode_bits.luma[mode as usize]
    }

    /// The same for both planes of chroma.
    #[inline(always)]
    fn chroma_error(&self, mode: ChromaMode, mbx: usize, mby: usize, lambda: f64) -> f64 {
        let width = usize::from(self.macroblock_width) * 8;
        let mut error = 0;
        for (top, left, source) in [
            (&self.top_border_u, &self.left_border_u, &self.frame.ubuf),
            (&self.top_border_v, &self.left_border_v, &self.frame.vbuf),
        ] {
            let predicted = self.get_predicted_chroma_block(mode, mbx, mby, top, left);
            error += plane_error::<8>(&predicted, CHROMA_STRIDE, &source[mby * 8 * width + mbx * 8..], width);
        }
        f64::from(error) + lambda * self.mode_bits.chroma[mode as usize]
    }

    #[inline(always)]
    fn luma16_cost(&self, mode: LumaMode, mbx: usize, mby: usize, lambda: f64) -> f64 {
        let predicted = self.get_predicted_luma_block_16x16(mode, mbx, mby);
        let blocks = self.get_luma_blocks_from_predicted_16x16(&predicted, mbx, mby);
        let (levels, bits) = self.quantise_luma_16x16(&blocks, &self.segments[0], mbx);
        let residue = self.get_dequantized_blocks_from_coeffs_luma_16x16(&levels);
        let width = usize::from(self.macroblock_width) * 16;
        let mut distortion = 0;
        for (i, block) in residue.as_chunks::<16>().0.iter().enumerate() {
            let (x, y) = ((i % 4) * 4, (i / 4) * 4);
            distortion += block_error(
                (&predicted, (y + 1) * LUMA_STRIDE + x + 1, LUMA_STRIDE),
                block,
                (&self.frame.ybuf, (mby * 16 + y) * width + mbx * 16 + x, width),
            );
        }
        let mode_bits = self.mode_bits.luma[mode as usize];
        f64::from(distortion) + lambda * (bits + mode_bits)
    }

    #[inline(always)]
    fn chroma_cost(&self, mode: ChromaMode, mbx: usize, mby: usize, lambda: f64) -> f64 {
        let width = usize::from(self.macroblock_width) * 8;
        let mut bits = self.mode_bits.chroma[mode as usize];
        let mut distortion = 0;
        for (plane, top, left, source) in [
            (ChromaPlane::U, &self.top_border_u, &self.left_border_u, &self.frame.ubuf),
            (ChromaPlane::V, &self.top_border_v, &self.left_border_v, &self.frame.vbuf),
        ] {
            let predicted = self.get_predicted_chroma_block(mode, mbx, mby, top, left);
            let blocks = self.get_chroma_blocks_from_predicted(&predicted, source, mbx, mby);
            let (coeffs, plane_bits) = self.quantise_chroma(&blocks, plane, mbx);
            bits += plane_bits;
            let residue = self.get_dequantized_blocks_from_coeffs_chroma(&coeffs);
            for (i, block) in residue.as_chunks::<16>().0.iter().enumerate() {
                let (x, y) = ((i % 2) * 4, (i / 2) * 4);
                distortion += block_error(
                    (&predicted, (y + 1) * CHROMA_STRIDE + x + 1, CHROMA_STRIDE),
                    block,
                    (source, (mby * 8 + y) * width + mbx * 8 + x, width),
                );
            }
        }
        f64::from(distortion) + lambda * bits
    }

    #[inline(always)]
    fn choose_subblock_modes(&self, mbx: usize, mby: usize, lambda: f64, limit: f64) -> Option<[IntraMode; 16]> {
        const STRIDE: usize = LUMA_STRIDE;
        let width = usize::from(self.macroblock_width) * 16;
        let segment = self.segments[0];
        let steps = Steps { dc: segment.ydc, ac: segment.yac };
        let mut buffer = create_border_luma(
            mbx,
            mby,
            self.macroblock_width.into(),
            &self.top_border_y,
            &self.left_border_y,
        );
        let trials = if self.drafting { DRAFT_SUBBLOCK_TRIALS } else { SUBBLOCK_TRIALS };
        let mut modes = [IntraMode::DC; 16];
        let mut contexts = self.luma_contexts(mbx);
        let mut total = lambda * self.mode_bits.luma[LumaMode::B as usize];
        for index in 0..16 {
            let (sx, sy) = (index % 4, index / 4);
            let (x0, y0) = (sx * 4 + 1, sy * 4 + 1);
            let at = y0 * STRIDE + x0;
            let source = (mby * 16 + y0 - 1) * width + mbx * 16 + x0 - 1;
            let context = contexts.of(index);
            let top = if sy == 0 { self.top_b_pred[mbx * 4 + sx] } else { modes[index - 4] };
            let left = if sx == 0 { self.left_b_pred[sy] } else { modes[index - 1] };
            let mode_bits = &subblock_mode_bits()[top as usize][left as usize];
            let mut best = (f64::INFINITY, IntraMode::DC, [0; 16], [0; 16]);
            let mut samples = [0u8; 16];
            for (y, row) in samples.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                row.copy_from_slice(&self.frame.ybuf[source + y * width..][..4]);
            }
            let predictions = predictions(&buffer, at);
            let mut candidates = [(0.0, IntraMode::DC); SUBBLOCK_MODES.len()];
            for (candidate, mode) in candidates.iter_mut().zip(SUBBLOCK_MODES) {
                let error = samples_error(&predictions[mode as usize], &[0; 16], &samples);
                *candidate = (f64::from(error) + lambda * mode_bits[mode as usize], mode);
            }
            for trial in 0..trials {
                // the first of the lowest, as a stable sort would give
                let mut lowest = trial;
                for other in trial + 1..candidates.len() {
                    if candidates[other].0 < candidates[lowest].0 {
                        lowest = other;
                    }
                }
                candidates[trial..=lowest].rotate_right(1);
                let mode = candidates[trial].1;
                let predicted = &predictions[mode as usize];
                let mut block: [i32; 16] = core::array::from_fn(|i| i32::from(samples[i]) - i32::from(predicted[i]));
                transform::dct4x4(&mut block);
                let levels = self.rate_model.quantise(Plane::YCoeff0, &block, steps, 0, context);
                for (i, (c, &l)) in block.iter_mut().zip(&levels).enumerate() {
                    *c = l * i32::from(if i > 0 { segment.yac } else { segment.ydc });
                }
                transform::idct4x4(&mut block);
                let distortion = samples_error(predicted, &block, &samples);
                let mode_cost = f64::from(distortion) + lambda * mode_bits[mode as usize];
                if mode_cost >= best.0 {
                    continue;
                }
                let bits = self.rate_model.block_bits(Plane::YCoeff0, &levels, 0, context) + mode_bits[mode as usize];
                let cost = f64::from(distortion) + lambda * bits;
                if cost < best.0 {
                    best = (cost, mode, levels, block);
                }
            }
            let (cost, mode, levels, residue) = best;
            total += cost;
            if total >= limit {
                return None;
            }
            predict_subblock(&mut buffer, mode, x0, y0);
            add_residue(&mut buffer, &residue, y0, x0, STRIDE);
            contexts.set(index, &levels);
            modes[index] = mode;
        }
        Some(modes)
    }
}
