//! The best way to predict a macroblock from the samples around it.

use super::{
    Choice, Decision,
    residual::{Chroma, Luma, difference},
};
use crate::encoders::{
    common::kernels::{satd, satd4},
    h264::{
        cabac::Counter,
        intra::{Available, DC, Edges, MODES},
        picture::{
            CHROMA_MB, CHROMA_MODES, ChromaMode, LUMA_MODES, LumaMode, MB, Samples, predict_chroma, predict_luma,
        },
        rebuild::{add_block4, add_block8, add_chroma, add_luma},
        syntax::{
            BLOCKS, Kind, LUMA_CBP_ALL, Levels, Macroblock, block_position, predicted_mode, total, write_block_mode,
            write_chroma_mode, write_intra_type, write_skip, write_transform_size,
        },
    },
};

/// Rows of the canvas hold the corner, the macroblock and eight samples behind it.
const STRIDE: usize = 32;
const CANVAS: usize = STRIDE * (MB + 1);
const ORIGIN: usize = STRIDE + 1;
/// Modes with the smallest transformed differences whose levels are tried.
const TRIED_MODES: usize = 2;
const BITS_OTHER_MODE: u32 = 4;
const BITS_PREDICTED_MODE: u32 = 1;

/// The modes of small blocks with their levels and the samples a decoder makes of them.
struct Small {
    modes: [u8; 16],
    levels: [i16; MB * MB],
    cbp: u8,
    samples: [u8; MB * MB],
    cost: f32,
}

const fn top_right_4x4(bx: usize, by: usize, top: bool, top_right: bool) -> bool {
    match (bx, by) {
        (3, 0) => top_right,
        (_, 0) => top,
        (0 | 2, _) | (1, 2) => true,
        _ => false,
    }
}

const fn top_right_8x8(quadrant: usize, top: bool, top_right: bool) -> bool {
    match quadrant {
        0 => top,
        1 => top_right,
        2 => true,
        _ => false,
    }
}

/// The `N` smallest entries, the best one first.
fn smallest<T: Copy, const N: usize>(items: impl Iterator<Item = (u32, T)>) -> [Option<(u32, T)>; N] {
    let mut best = [None; N];
    for item in items {
        let at = best
            .iter()
            .position(|known: &Option<(u32, T)>| known.is_none_or(|known| item.0 < known.0));
        if let Some(at) = at {
            best[at..].rotate_right(1);
            best[at] = Some(item);
        }
    }
    best
}

impl Decision<'_> {
    fn canvas(&self) -> [u8; CANVAS] {
        let mut canvas = [0; CANVAS];
        let border = &self.border.luma;
        if let Some(top) = border.top {
            canvas[0] = border.corner;
            canvas[1..=MB].copy_from_slice(&top);
        }
        if let Some(top_right) = self.border.top_right {
            canvas[1 + MB..][..top_right.len()].copy_from_slice(&top_right);
        }
        if let Some(left) = border.left {
            for (row, sample) in canvas[STRIDE..].chunks_mut(STRIDE).zip(left) {
                row[0] = sample;
            }
        }
        canvas
    }

    /// Intra 4x4 or, with the large transform, Intra 8x8. `None` as soon as the cost passes `limit`.
    fn small_blocks(&self, large: bool, limit: f32) -> Option<Small> {
        let mut canvas = self.canvas();
        let (has_top, has_left) = (self.border.luma.top.is_some(), self.border.luma.left.is_some());
        let has_top_right = self.border.top_right.is_some();
        let mut out = Small {
            modes: [DC; 16],
            levels: [0; MB * MB],
            cbp: 0,
            samples: [0; MB * MB],
            cost: 0.0,
        };
        let mut totals = [0; 16];
        let around = &self.setting.around;
        let mode_prices = [true, false].map(|same| self.price(|sink| write_block_mode(sink, u8::from(same), 1)));
        for index in (0..16).step_by(if large { 4 } else { 1 }) {
            let (bx, by) = block_position(index);
            let available = Available {
                left: bx > 0 || has_left,
                top: by > 0 || has_top,
                corner: (bx > 0 || has_left) && (by > 0 || has_top),
                top_right: if large {
                    top_right_8x8(index / 4, has_top, has_top_right)
                } else {
                    top_right_4x4(bx, by, has_top, has_top_right)
                },
            };
            let (at, from) = (ORIGIN + (by * STRIDE + bx) * 4, (by * MB + bx) * 4);
            let expected = predicted_mode(around, &out.modes, bx, by);
            let modes = (0..MODES as u8).filter(|&mode| available.allows(mode));
            let bits = |mode: u8| {
                self.motion_bit
                    * if mode == expected {
                        BITS_PREDICTED_MODE
                    } else {
                        BITS_OTHER_MODE
                    }
            };
            let mode_price = |mode: u8| mode_prices[usize::from(mode != expected)];
            let source = &self.source.luma[from..];
            let mode = if large {
                let edges = Edges::of_8x8(&canvas, STRIDE, at, available);
                let ranked: [_; TRIED_MODES] = smallest(modes.map(|mode| {
                    let prediction = edges.predict_8x8(mode);
                    (satd((source, MB), (&prediction, 8), (8, 8)) + bits(mode), mode)
                }));
                let mut best = (f32::INFINITY, DC, [0; 64], [0; 64]);
                for (_, mode) in ranked.into_iter().flatten() {
                    let prediction = edges.predict_8x8(mode);
                    let mut block = [0; 64];
                    block
                        .as_chunks_mut::<8>()
                        .0
                        .iter_mut()
                        .zip(source.chunks(MB))
                        .for_each(|(to, row)| to.copy_from_slice(&row[..8]));
                    let residual = difference::<8, 64>(&block, &prediction, 8);
                    let mut levels = [0; 64];
                    let cost = self.block8(&residual, &mut levels).0 + mode_price(mode);
                    if cost < best.0 {
                        best = (cost, mode, levels, prediction);
                    }
                }
                let (cost, mode, levels, prediction) = best;
                put(&mut canvas[at..], &prediction, 8);
                add_block8(&mut canvas, STRIDE, at, &levels, self.qp);
                out.levels[index * 16..][..64].copy_from_slice(&levels);
                out.cost += cost;
                mode
            } else {
                let mut block = [0; 16];
                block
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(source.chunks(MB))
                    .for_each(|(to, row)| to.copy_from_slice(&row[..4]));
                let edges = Edges::of_4x4(&canvas, STRIDE, at, available);
                let ranked: [_; TRIED_MODES] =
                    smallest(modes.map(|mode| (satd4(&block, &edges.predict_4x4(mode)) + bits(mode), mode)));
                let mut best = (f32::INFINITY, DC, [0; 16], [0; 16]);
                for (_, mode) in ranked.into_iter().flatten() {
                    let prediction = edges.predict_4x4(mode);
                    let residual = difference::<4, 16>(&block, &prediction, 4);
                    let mut levels = [0; 16];
                    let cost = self.block4(&residual, &totals, (bx, by), true, &mut levels).0 + mode_price(mode);
                    if cost < best.0 {
                        best = (cost, mode, levels, prediction);
                    }
                }
                let (cost, mode, levels, prediction) = best;
                put(&mut canvas[at..], &prediction, 4);
                add_block4(&mut canvas, STRIDE, at, &levels, self.qp);
                totals[by * BLOCKS + bx] = total(&levels);
                out.levels[index * 16..][..16].copy_from_slice(&levels);
                out.cost += cost;
                mode
            };
            if out.cost > limit {
                return None;
            }
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                if large || (dx, dy) == (0, 0) {
                    out.modes[(by + dy) * BLOCKS + bx + dx] = mode;
                }
            }
        }
        for (quadrant, levels) in out.levels.as_chunks::<64>().0.iter().enumerate() {
            let (without, with) = self.pattern_prices(out.cbp, quadrant);
            if total(levels) > 0 {
                out.cbp |= 1 << quadrant;
                out.cost += with;
            } else {
                out.cost += without;
            }
        }
        for (to, row) in out
            .samples
            .as_chunks_mut::<MB>()
            .0
            .iter_mut()
            .zip(canvas[STRIDE..].chunks(STRIDE))
        {
            to.copy_from_slice(&row[1..=MB]);
        }
        Some(out)
    }

    fn best_chroma(&self) -> (ChromaMode, Chroma, [[u8; CHROMA_MB * CHROMA_MB]; 2]) {
        let around = &self.setting.around;
        let predictions = CHROMA_MODES.into_iter().filter_map(|mode| {
            let [cb, cr] = [0, 1].map(|plane| predict_chroma(&self.border.chroma[plane], mode));
            let predictions = [cb?, cr?];
            let cost: u32 = (0..2)
                .map(|plane| {
                    satd(
                        (&self.source.chroma[plane], CHROMA_MB),
                        (&predictions[plane], CHROMA_MB),
                        (8, 8),
                    )
                })
                .sum();
            Some((cost, (mode, predictions)))
        });
        let ranked: [_; TRIED_MODES] = smallest(predictions);
        let mut best: Option<(f32, ChromaMode, Chroma, _)> = None;
        for (_, (mode, predictions)) in ranked.into_iter().flatten() {
            let chroma = self.chroma(&predictions, true);
            let cost = chroma.cost + self.price(|sink| write_chroma_mode(sink, around, mode));
            if best.as_ref().is_none_or(|known| cost < known.0) {
                best = Some((cost, mode, Chroma { cost, ..chroma }, predictions));
            }
        }
        let (_, mode, chroma, predictions) = best.expect("DC prediction needs no samples");
        (mode, chroma, predictions)
    }

    fn best_whole(&self) -> (LumaMode, Luma, [u8; MB * MB]) {
        let ranked: [_; TRIED_MODES] = smallest(LUMA_MODES.into_iter().filter_map(|mode| {
            let prediction = predict_luma(&self.border.luma, mode)?;
            let cost = satd((&self.source.luma, MB), (&prediction, MB), (MB, MB));
            Some((cost, (mode, prediction)))
        }));
        ranked
            .into_iter()
            .flatten()
            .map(|(_, (mode, prediction))| (mode, self.whole_luma(&prediction), prediction))
            .min_by(|a, b| a.1.cost.total_cmp(&b.1.cost))
            .expect("DC prediction needs no samples")
    }

    /// Transformed differences of the best prediction of the whole macroblock, a cheap guess of what `intra` can reach.
    pub(super) fn intra_estimate(&self) -> u32 {
        LUMA_MODES
            .into_iter()
            .filter_map(|mode| predict_luma(&self.border.luma, mode))
            .map(|prediction| satd((&self.source.luma, MB), (&prediction, MB), (MB, MB)))
            .min()
            .unwrap_or(u32::MAX)
    }

    /// The best intra macroblock; `None` when all cost more than `limit`.
    pub(super) fn intra(&self, limit: f32) -> Option<Choice> {
        let around = &self.setting.around;
        let not_skipped = |sink: &mut Counter| {
            if !self.setting.is_key() {
                write_skip(sink, &self.setting, false);
            }
        };
        let small_type = self.price(|sink| {
            not_skipped(sink);
            write_intra_type(sink, &self.setting, None, 0);
        });
        let small_blocks = |large: bool, limit: f32| {
            let bias = if large && self.habits.large_transform {
                super::STRONG_BIAS
            } else {
                0.0
            };
            let header = small_type + self.price(|sink| write_transform_size(sink, around, large)) - bias;
            let mut small = self.small_blocks(large, limit - header)?;
            small.cost += header;
            (small.cost < limit).then_some((small, large))
        };
        // when the luma alone is too expensive here, it is so everywhere
        let first = small_blocks(self.large_transform, limit);
        if first.is_none() && limit.is_finite() {
            return None;
        }
        let (chroma_mode, chroma, chroma_predictions) = self.best_chroma();
        let (mode, whole, prediction) = self.best_whole();
        let pattern = whole.cbp | chroma.cbp << 4;
        // the pattern of chroma is part of the type here and was counted with chroma, which makes no difference between the modes
        let whole_cost = whole.cost
            + self.price(|sink| {
                not_skipped(sink);
                write_intra_type(sink, &self.setting, Some(mode), pattern & LUMA_CBP_ALL);
            });
        let limit = limit - chroma.cost;
        let mut small = first.filter(|(small, _)| small.cost < whole_cost.min(limit));
        if self.large_transform {
            let best_cost = small.as_ref().map_or(whole_cost.min(limit), |(small, _)| small.cost);
            small = small_blocks(false, best_cost).or(small);
        }
        if small.is_none() && whole_cost > limit {
            return None;
        }
        let mut samples = Samples {
            luma: prediction,
            chroma: chroma_predictions,
        };
        let mut mb = Macroblock {
            kind: Kind::Intra16(mode),
            chroma_mode,
            transform8: false,
            cbp: pattern,
            levels: Levels {
                luma_dc: whole.dc,
                luma: whole.levels,
                chroma_dc: chroma.dc,
                chroma: chroma.ac,
            },
        };
        if let Some((small, large)) = small {
            mb.kind = Kind::Intra4(small.modes);
            mb.transform8 = large;
            mb.cbp = small.cbp | chroma.cbp << 4;
            mb.levels.luma = small.levels;
            samples.luma = small.samples;
        } else {
            add_luma(&mut samples.luma, &mb, self.qp);
        }
        add_chroma(&mut samples, &mb, self.qp);
        Some(Choice { mb, samples })
    }
}

/// Writes a square of `side` samples to the canvas.
fn put(canvas: &mut [u8], block: &[u8], side: usize) {
    for (row, samples) in canvas.chunks_mut(STRIDE).zip(block.chunks_exact(side)) {
        row[..side].copy_from_slice(samples);
    }
}
