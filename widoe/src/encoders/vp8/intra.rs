//! Macroblocks predicted from the samples around them in the same frame.

use crate::{
    decoders::vp8::rebuilding::{BlockMode, LumaMode, predict_block},
    encoders::vp8::{
        canvas::{Canvas, Square},
        modes::{BLOCK_MODES, ModeProbabilities, WHOLE_MODES, bits_of, of_blocks, predict_whole},
        reference::{Luma, MB, difference},
        residual::{Around, Chroma, Coded, LUMA_BLOCKS, Quantizer, Residual, block_difference},
        tokens::Levels,
    },
};

/// The modes of the blocks of 4x4 samples of a macroblock.
pub type BlockModes = [BlockMode; LUMA_BLOCKS];

#[derive(Clone, Copy)]
pub struct Intra {
    pub luma: LumaMode,
    pub chroma: LumaMode,
    pub blocks: BlockModes,
}

/// The samples of a macroblock.
#[derive(Clone)]
pub struct Samples {
    pub luma: Luma,
    pub chroma: [Chroma; 2],
}

/// Where a macroblock is and what it borders on.
pub struct Place<'a> {
    pub column: usize,
    pub row: usize,
    pub around: Around,
    /// The modes of the macroblocks above and to the left.
    pub modes: [&'a BlockModes; 2],
}

pub struct IntraCoder<'a> {
    pub quantizer: &'a Quantizer,
    pub probabilities: &'a ModeProbabilities,
    /// How many of the ten modes of a small block are coded to find the best.
    pub tried: usize,
}

pub struct Choice<M> {
    pub mode: M,
    pub residual: Option<Box<Residual>>,
    pub cost: f32,
    pub samples: Samples,
}

struct Blocks {
    modes: BlockModes,
    levels: [Levels; LUMA_BLOCKS],
    cost: f32,
    samples: Luma,
}

impl IntraCoder<'_> {
    /// `canvases` hold the row of macroblocks. The best intra macroblock, or none if all cost more than `limit`. The samples in the canvases are left undefined where it is.
    pub fn choose(
        &self,
        canvases: &mut [Canvas; 3],
        source: &Samples,
        place: &Place<'_>,
        limit: f32,
    ) -> Option<Choice<Intra>> {
        let exists = [place.row > 0, place.column > 0];
        let at = (place.column * MB, 0);
        let lambda = self.quantizer.lambda;

        let edges = [1, 2].map(|plane| canvases[plane].edges::<{ MB / 2 }>(at.0 / 2, at.1 / 2));
        let (chroma, chroma_prediction, chroma_coded) = cheapest(WHOLE_MODES.map(|mode| {
            let prediction = edges.each_ref().map(|edges| predict_whole(mode, edges, exists));
            let mut coded = self.quantizer.chroma(&source.chroma, &prediction, place.around);
            coded.cost += lambda * bits_of(|mut put| self.probabilities.write_chroma(mode, &mut put));
            (mode, prediction, coded)
        }));
        let edges = canvases[0].edges::<MB>(at.0, at.1);
        let (luma, luma_prediction, luma_coded) = cheapest(WHOLE_MODES.map(|mode| {
            let prediction = predict_whole(mode, &edges, exists);
            let mut coded = self.quantizer.luma(&source.luma, &prediction, place.around);
            coded.cost += lambda * bits_of(|mut put| self.probabilities.write_luma(mode, &mut put));
            (mode, prediction, coded)
        }));

        let steps = &self.quantizer.steps;
        let mut samples = Samples {
            luma: luma_prediction,
            chroma: chroma_prediction,
        };
        let budget = luma_coded.cost.min(limit - chroma_coded.cost);
        if let Some(blocks) = self.blocks(&mut canvases[0], &source.luma, place, budget) {
            let residual = Residual {
                second_luma: None,
                luma: blocks.levels,
                chroma: chroma_coded.levels,
            };
            residual.add_chroma(steps, &mut samples.chroma);
            samples.luma = blocks.samples;
            return Some(Choice {
                mode: Intra {
                    luma: LumaMode::Blocks,
                    chroma,
                    blocks: blocks.modes,
                },
                cost: blocks.cost + chroma_coded.cost,
                residual: (!residual.is_empty()).then(|| Box::new(residual)),
                samples,
            });
        }
        let cost = luma_coded.cost + chroma_coded.cost;
        if cost > limit {
            return None;
        }
        let (second, levels) = luma_coded.levels;
        let residual = Residual {
            second_luma: Some(second),
            luma: levels,
            chroma: chroma_coded.levels,
        };
        let is_coded = !residual.is_empty() && cost < luma_coded.error + chroma_coded.error;
        if is_coded {
            residual.add_luma(steps, &mut samples.luma);
            residual.add_chroma(steps, &mut samples.chroma);
        }
        Some(Choice {
            mode: Intra {
                luma,
                chroma,
                blocks: [of_blocks(luma); LUMA_BLOCKS],
            },
            residual: is_coded.then(|| Box::new(residual)),
            cost,
            samples,
        })
    }

    /// Every block of 4x4 samples with its own mode, unless that costs more than `budget`.
    fn blocks(&self, canvas: &mut Canvas, source: &Luma, place: &Place<'_>, budget: f32) -> Option<Blocks> {
        let lambda = self.quantizer.lambda;
        let bit_price = lambda.sqrt();
        let mut out = Blocks {
            modes: [BlockMode::Dc; LUMA_BLOCKS],
            levels: [[0; 16]; LUMA_BLOCKS],
            cost: lambda * bits_of(|mut put| self.probabilities.write_luma(LumaMode::Blocks, &mut put)),
            samples: [[0; MB]; MB],
        };
        let mut around = place.around;
        let origin = (place.column * MB, 0);
        for index in 0..LUMA_BLOCKS {
            if out.cost > budget {
                return None;
            }
            let (x, y) = (index % 4 * 4, index / 4 * 4);
            let edges = canvas.edges::<4>(origin.0 + x, origin.1 + y);
            // the blocks on the right all use the samples above the next macroblock
            let following = canvas.following(origin.0 + x, if index % 4 == 3 { origin.1 } else { origin.1 + y });
            let target: Square<4> =
                std::array::from_fn(|row| std::array::from_fn(|column| source[y + row][x + column]));
            let neighbours = block_neighbours(&out.modes, place.modes, index);
            let mut candidates = BLOCK_MODES.map(|mode| {
                let prediction = predict_block(mode, edges.above, following, edges.left, edges.corner);
                let (coefficients, difference) = block_difference(&target, &prediction);
                let bits = bits_of(|mut put| self.probabilities.write_block(mode, neighbours, &mut put));
                (difference + bit_price * bits, mode, prediction, coefficients, bits)
            });
            candidates.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            let mut best = None;
            let mut least = f32::MAX;
            for (_, mode, prediction, coefficients, bits) in &candidates[..self.tried] {
                let (levels, cost) = self.quantizer.luma_block(coefficients, index, &around);
                let cost = cost + lambda * bits;
                if cost < least {
                    least = cost;
                    best = Some((*mode, *prediction, levels));
                }
            }
            let (mode, mut samples, levels) = best?;
            self.quantizer.add_luma_block(&levels, &mut samples);
            Quantizer::note_block(index, &levels, &mut around);
            canvas.store(origin.0 + x, origin.1 + y, &samples);
            for (row, samples) in out.samples[y..].iter_mut().zip(&samples) {
                row[x..x + 4].copy_from_slice(samples);
            }
            out.modes[index] = mode;
            out.levels[index] = levels;
            out.cost += least;
        }
        (out.cost <= budget).then_some(out)
    }
}

/// The modes above and to the left of a small block, `around` those of the macroblocks there.
pub fn block_neighbours(modes: &BlockModes, [above, left]: [&BlockModes; 2], index: usize) -> [BlockMode; 2] {
    [
        if index < 4 { above[index + 12] } else { modes[index - 4] },
        if index.is_multiple_of(4) {
            left[index + 3]
        } else {
            modes[index - 1]
        },
    ]
}

/// Whether a prediction of the whole macroblock from the samples around it is at most `limit` off.
pub fn is_promising(canvas: &Canvas, source: &Luma, place: &Place<'_>, limit: f32) -> bool {
    let edges = canvas.edges::<MB>(place.column * MB, 0);
    let exists = [place.row > 0, place.column > 0];
    WHOLE_MODES
        .into_iter()
        .any(|mode| difference(source, &predict_whole(mode, &edges, exists)) as f32 <= limit)
}

fn cheapest<P, T, const N: usize>(ways: [(LumaMode, P, Coded<T>); N]) -> (LumaMode, P, Coded<T>) {
    ways.into_iter()
        .min_by(|a, b| a.2.cost.total_cmp(&b.2.cost))
        .expect("there are several modes")
}
