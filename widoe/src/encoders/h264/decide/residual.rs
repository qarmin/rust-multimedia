//! The levels of the residual of a macroblock against a prediction, with their cost.

use std::cell::OnceCell;

use super::Decision;
use crate::encoders::h264::{
    cabac::{CATEGORIES, Category, Contexts, Counter},
    levels::{Prices, energy},
    picture::{CHROMA_MB, MB},
    syntax::{
        AC_LEVELS, BLOCKS, CHROMA_BLOCKS, LUMA_CBP_ALL, block_position, chroma_flag_context, dc_flag_context,
        luma_flag_context, total, write_chroma_cbp, write_luma_cbp,
    },
    transform::{ZIGZAG, forward, hadamard2, hadamard4},
    transform8::{ZIGZAG8, forward8},
};

/// A block whose squared error is worth fewer bits than this gets no levels, which would hardly cost less.
const LEAST_BITS: f32 = 8.0;
const NO_SCAN: [usize; 4] = [0, 1, 2, 3];

/// Levels of luma with the squared error and the weighted bits of them and of their pattern.
pub(super) struct Luma {
    pub(super) levels: [i16; MB * MB],
    pub(super) dc: [i16; 16],
    pub(super) cbp: u8,
    pub(super) cost: f32,
    /// Squared error without any levels.
    pub(super) empty: f32,
}

pub(super) struct Chroma {
    pub(super) dc: [[i16; 4]; 2],
    pub(super) ac: [[[i16; 16]; 4]; 2],
    pub(super) cbp: u8,
    pub(super) cost: f32,
    pub(super) empty: f32,
}

/// The difference of a square of `SIDE` samples of two blocks whose rows are `stride` apart; `N` is the side squared.
pub(super) fn difference<const SIDE: usize, const N: usize>(
    source: &[u8],
    prediction: &[u8],
    stride: usize,
) -> [i32; N] {
    let mut out = [0; N];
    let rows = source.chunks(stride).zip(prediction.chunks(stride));
    for (to, (a, b)) in out.as_chunks_mut::<SIDE>().0.iter_mut().zip(rows) {
        if let (Some(a), Some(b)) = (a.first_chunk::<SIDE>(), b.first_chunk::<SIDE>()) {
            *to = std::array::from_fn(|x| i32::from(a[x]) - i32::from(b[x]));
        }
    }
    out
}

impl Decision<'_> {
    /// Weighted bits of what `write` puts out.
    pub(super) fn price(&self, write: impl FnOnce(&mut Counter)) -> f32 {
        let mut counter = Counter::new(self.contexts);
        write(&mut counter);
        counter.bits * self.bit
    }

    fn flag_prices(&self, context: usize) -> (f32, f32) {
        (
            self.contexts.price(context, false) * self.bit,
            self.contexts.price(context, true) * self.bit,
        )
    }

    /// Price of the bit of a quadrant in the pattern whose lower bits are `cbp`, without and with levels.
    pub(super) fn pattern_prices(&self, cbp: u8, quadrant: usize) -> (f32, f32) {
        let around = &self.setting.around;
        (
            self.price(|sink| write_luma_cbp(sink, around, cbp, quadrant)),
            self.price(|sink| write_luma_cbp(sink, around, cbp | 1 << quadrant, quadrant)),
        )
    }

    /// Levels of one 4x4 block of luma with its cost, and its squared error without them; `totals` are those of the blocks before.
    pub(super) fn block4(
        &self,
        residual: &[i32; 16],
        totals: &[u8; 16],
        position: (usize, usize),
        intra: bool,
        out: &mut [i16],
    ) -> (f32, f32) {
        let scale = &self.quantiser.luma;
        let exact = scale.levels(&forward(residual), &ZIGZAG);
        let empty = energy(scale, &exact, 0);
        let flag = luma_flag_context(&self.setting.around, totals, position, Category::Luma, intra);
        let (absent, present) = self.flag_prices(flag);
        match self.prices.of(Category::Luma).choose(scale, &exact, 0, out) {
            Some(change) if change + present < absent => (empty + change + present, empty),
            _ => {
                out.fill(0);
                (empty + absent, empty)
            }
        }
    }

    /// Whether hardly any levels cost less than the error that they could take away.
    fn is_negligible(&self, residual: &[i32]) -> bool {
        (squares(residual) as f32) < LEAST_BITS * self.bit
    }

    pub(super) fn block8(&self, residual: &[i32; 64], out: &mut [i16]) -> (f32, f32) {
        if self.is_negligible(residual) {
            out.fill(0);
            let empty = squares(residual) as f32;
            return (empty, empty);
        }
        let scale = &self.quantiser.luma8;
        let exact = scale.levels(&forward8(residual), &ZIGZAG8);
        let empty = energy(scale, &exact, 0);
        match self.prices.luma8().choose(scale, &exact, 0, out) {
            Some(change) if change < 0.0 => (empty + change, empty),
            _ => {
                out.fill(0);
                (empty, empty)
            }
        }
    }

    /// The luma of an inter macroblock with either transform, unless it costs more than `limit`.
    pub(super) fn inter_luma(&self, prediction: &[u8; MB * MB], transform8: bool, limit: f32) -> Option<Luma> {
        let mut luma = Luma {
            levels: [0; MB * MB],
            dc: [0; 16],
            cbp: 0,
            cost: 0.0,
            empty: 0.0,
        };
        let mut totals = [0; 16];
        for quadrant in 0..4 {
            let levels = &mut luma.levels[quadrant * 64..][..64];
            let (mut cost, mut empty) = (0.0, 0.0);
            if transform8 {
                let at = (quadrant / 2 * MB + quadrant % 2) * 8;
                let residual = difference::<8, 64>(&self.source.luma[at..], &prediction[at..], MB);
                (cost, empty) = self.block8(&residual, levels);
            } else {
                for (index, levels) in levels.as_chunks_mut::<16>().0.iter_mut().enumerate() {
                    let (bx, by) = block_position(quadrant * 4 + index);
                    let at = (by * MB + bx) * 4;
                    let residual = difference::<4, 16>(&self.source.luma[at..], &prediction[at..], MB);
                    let (block, without) = self.block4(&residual, &totals, (bx, by), false, levels);
                    totals[by * BLOCKS + bx] = total(levels);
                    cost += block;
                    empty += without;
                }
            }
            let (without, with) = self.pattern_prices(luma.cbp, quadrant);
            luma.empty += empty;
            if total(levels) > 0 && cost + with < empty + without {
                luma.cbp |= 1 << quadrant;
                luma.cost += cost + with;
            } else {
                levels.fill(0);
                for index in 0..4 {
                    let (bx, by) = block_position(quadrant * 4 + index);
                    totals[by * BLOCKS + bx] = 0;
                }
                luma.cost += empty + without;
            }
            if luma.cost > limit {
                return None;
            }
        }
        Some(luma)
    }

    /// The luma of an Intra 16x16 macroblock, without the price of its pattern.
    pub(super) fn whole_luma(&self, prediction: &[u8; MB * MB]) -> Luma {
        let around = &self.setting.around;
        let scale = &self.quantiser.luma;
        let mut luma = Luma {
            levels: [0; MB * MB],
            dc: [0; 16],
            cbp: 0,
            cost: 0.0,
            empty: 0.0,
        };
        let (mut dc, mut totals) = ([0; 16], [0; 16]);
        let (mut cost, mut empty) = (0.0, 0.0);
        for (index, levels) in luma.levels.as_chunks_mut::<16>().0.iter_mut().enumerate() {
            let (bx, by) = block_position(index);
            let at = (by * MB + bx) * 4;
            let transformed = forward(&difference::<4, 16>(&self.source.luma[at..], &prediction[at..], MB));
            dc[by * BLOCKS + bx] = transformed[0];
            let exact = scale.levels(&transformed, &ZIGZAG);
            let without = energy(scale, &exact, 1);
            let flag = luma_flag_context(around, &totals, (bx, by), Category::LumaAc, true);
            let (absent, present) = self.flag_prices(flag);
            empty += without;
            cost += without
                + match self
                    .prices
                    .of(Category::LumaAc)
                    .choose(scale, &exact, 1, &mut levels[..AC_LEVELS])
                {
                    Some(change) if change + present < absent => change + present,
                    _ => {
                        levels.fill(0);
                        absent
                    }
                };
            totals[by * BLOCKS + bx] = total(levels);
        }
        if totals.iter().any(|&total| total > 0) && cost < empty {
            luma.cbp = LUMA_CBP_ALL;
            luma.cost = cost;
        } else {
            luma.levels = [0; MB * MB];
            luma.cost = empty;
        }
        let scale = &self.quantiser.dc;
        let exact = scale.levels(&hadamard4(&dc).map(|value| value / 2), &ZIGZAG);
        let (absent, present) = self.flag_prices(dc_flag_context(around, 0, true));
        let without = energy(scale, &exact, 0);
        luma.empty = empty + without;
        luma.cost += without
            + match self.prices.of(Category::LumaDc).choose(scale, &exact, 0, &mut luma.dc) {
                Some(change) if change + present < absent => change + present,
                _ => {
                    luma.dc = [0; 16];
                    absent
                }
            };
        luma
    }

    /// Both planes of chroma with the price of their pattern.
    pub(super) fn chroma(&self, predictions: &[[u8; CHROMA_MB * CHROMA_MB]; 2], intra: bool) -> Chroma {
        let around = &self.setting.around;
        let quantiser = self.chroma_quantiser;
        let mut out = Chroma {
            dc: [[0; 4]; 2],
            ac: [[[0; 16]; 4]; 2],
            cbp: 0,
            cost: 0.0,
            empty: 0.0,
        };
        let mut totals = [[0; 4]; 2];
        // squared error and prices: DC without and with levels, AC likewise
        let (mut dc_empty, mut dc_cost, mut ac_empty, mut ac_cost) = (0.0, 0.0, 0.0, 0.0);
        for (plane, prediction) in predictions.iter().enumerate() {
            let source = &self.source.chroma[plane];
            let mut dc = [0; 4];
            for raster in 0..CHROMA_BLOCKS * CHROMA_BLOCKS {
                let position = (raster % CHROMA_BLOCKS, raster / CHROMA_BLOCKS);
                let at = (position.1 * CHROMA_MB + position.0) * 4;
                let transformed = forward(&difference::<4, 16>(&source[at..], &prediction[at..], CHROMA_MB));
                dc[raster] = transformed[0];
                let exact = quantiser.luma.levels(&transformed, &ZIGZAG);
                let without = energy(&quantiser.luma, &exact, 1);
                let flag = chroma_flag_context(around, totals, plane, position, intra);
                let (absent, present) = self.flag_prices(flag);
                let levels = &mut out.ac[plane][raster][..AC_LEVELS];
                ac_empty += without;
                ac_cost += without
                    + match self
                        .prices
                        .of(Category::ChromaAc)
                        .choose(&quantiser.luma, &exact, 1, levels)
                    {
                        Some(change) if change + present < absent => change + present,
                        _ => {
                            levels.fill(0);
                            absent
                        }
                    };
                totals[plane][raster] = total(levels);
            }
            let exact = quantiser.chroma_dc.levels(&hadamard2(&dc), &NO_SCAN);
            let without = energy(&quantiser.chroma_dc, &exact, 0);
            let (absent, present) = self.flag_prices(dc_flag_context(around, 1 + plane, intra));
            dc_empty += without;
            dc_cost += without
                + match self
                    .prices
                    .of(Category::ChromaDc)
                    .choose(&quantiser.chroma_dc, &exact, 0, &mut out.dc[plane])
                {
                    Some(change) if change + present < absent => change + present,
                    _ => {
                        out.dc[plane] = [0; 4];
                        absent
                    }
                };
        }
        out.empty = dc_empty + ac_empty;
        let any_dc = out.dc.as_flattened().iter().any(|&level| level != 0);
        let any_ac = totals.as_flattened().iter().any(|&total| total > 0);
        let options = [
            Some(out.empty),
            any_dc.then_some(dc_cost + ac_empty),
            any_ac.then_some(dc_cost + ac_cost),
        ];
        out.cost = f32::INFINITY;
        for (cbp, cost) in options.into_iter().enumerate() {
            let Some(cost) = cost else { continue };
            let cost = cost + self.price(|sink| write_chroma_cbp(sink, around, cbp as u8));
            if cost < out.cost {
                (out.cost, out.cbp) = (cost, cbp as u8);
            }
        }
        if out.cbp < 2 {
            out.ac = [[[0; 16]; 4]; 2];
        }
        if out.cbp == 0 {
            out.dc = [[0; 4]; 2];
        }
        out
    }
}

fn squares(residual: &[i32]) -> i32 {
    residual.iter().map(|value| value * value).sum()
}

/// Prices of all categories of blocks for the contexts at one macroblock, found when they are first asked for.
pub(super) struct AllPrices<'a> {
    contexts: &'a Contexts,
    bit: f32,
    luma8: OnceCell<Prices>,
    others: [OnceCell<Prices>; CATEGORIES],
}

impl<'a> AllPrices<'a> {
    pub(super) fn new(contexts: &'a Contexts, bit: f32) -> Self {
        Self {
            contexts,
            bit,
            luma8: OnceCell::new(),
            others: Default::default(),
        }
    }

    fn luma8(&self) -> &Prices {
        self.luma8.get_or_init(|| Prices::of_8x8(self.contexts, self.bit))
    }

    fn of(&self, category: Category) -> &Prices {
        let count = match category {
            Category::Luma | Category::LumaDc => 16,
            Category::LumaAc | Category::ChromaAc => AC_LEVELS,
            Category::ChromaDc => 4,
        };
        self.others[category as usize].get_or_init(|| Prices::of_category(self.contexts, self.bit, count, category))
    }
}
