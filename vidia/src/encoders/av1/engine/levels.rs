//! The choice of the levels of a transform block by their error and their price.

use super::{
    cdf::CdfContext,
    coef::{self, Block, LARGE, MAX_COEFFICIENTS, Neighbourhood, PADDED, end_group, kept, write_end},
    shape::Shape,
    symbols::{BIT, Price, price_of},
};

const TOKENS: usize = 4;
/// Prices of the parts of levels above three, by the level.
type LargePrices = [u16; LARGE as usize + 1];
/// More places than a scan can have groups of last levels.
const GROUPS: usize = 12;
/// Logarithms that the sides of transforms can have.
const SIDES: usize = 5;
/// By the shape and the group of the last place, for luma and chroma.
type GroupPrices = [[[[u32; GROUPS]; SIDES]; SIDES]; 2];
/// Largest level that is chosen; the syntax goes on.
const MAX_LEVEL: i32 = 16_000;

/// What the levels cost with the probabilities of the moment.
pub struct LevelPrices {
    tokens: [[[[u16; TOKENS]; 41]; 2]; 5],
    ends: [[[[u16; TOKENS - 1]; 4]; 2]; 5],
    large: [[[LargePrices; 21]; 2]; 4],
    groups: GroupPrices,
}

/// Prices of the last place being in a group; all places of a group cost about the same.
fn group_prices(cdf: &mut CdfContext) -> GroupPrices {
    let mut prices = [[[[0; GROUPS]; SIDES]; SIDES]; 2];
    for (chroma, across, down) in (0..2).flat_map(|chroma| {
        (0..SIDES).flat_map(move |across| {
            (across.saturating_sub(1)..SIDES.min(across + 2)).map(move |down| (chroma, across, down))
        })
    }) {
        let block = Block {
            shape: Shape::new(across as u8, down as u8),
            is_chroma: chroma > 0,
            is_inter: false,
            mode: 0,
            skip_context: 0,
            sign_context: 0,
        };
        let groups = end_group(block.scan().len() - 1) + 1;
        for (group, to) in prices[chroma][across][down].iter_mut().enumerate().take(groups) {
            let mut price = Price::default();
            write_end(&mut price, cdf, block, if group < 2 { group } else { 1 << (group - 1) });
            *to = price.total;
        }
    }
    prices
}

fn large_prices(cdf: [u16; 4]) -> LargePrices {
    let steps: [u32; TOKENS] = std::array::from_fn(|step| price_of(&cdf, 3, step));
    std::array::from_fn(|level| {
        let Some(rest) = level.checked_sub(TOKENS - 1) else {
            return 0;
        };
        let full = rest / 3;
        let price = full as u32 * steps[3] + if full < 4 { steps[rest % 3] } else { 0 };
        price as u16
    })
}

/// The price of the sign and of the code behind the largest level with probabilities of its own.
fn rest_price(magnitude: i32) -> u32 {
    if magnitude < LARGE {
        BIT
    } else {
        BIT * (2 + 2 * ((magnitude - LARGE + 1) as u32).ilog2())
    }
}

/// How the coefficients of a block relate to levels and errors, for the first one and all others.
pub struct Scale {
    pub inverse_steps: [f32; 2],
    /// Squared errors of samples for an error of one step.
    pub energies: [f32; 2],
    /// `PRICE_UNIT` in squared errors.
    pub lambda: f32,
    /// Added before the size of a level is cut off; the smaller one next to it is tried as well.
    pub rounding: f32,
}

/// Coefficients that are compared at once.
const LANES: usize = 8;

/// The highest place in the scan whose level is not zero when it is rounded.
fn last_large(shape: Shape, coefficients: &[f32; MAX_COEFFICIENTS], scale: &Scale) -> Option<usize> {
    let least = scale.inverse_steps.map(|inverse| (1.0 - scale.rounding) / inverse);
    let (width, height) = shape.coded();
    let places = coef::places(shape);
    let mut last = (coefficients[0].abs() >= least[0]).then_some(0);
    let groups = coefficients[..width * height].as_chunks::<LANES>().0;
    for (group, places) in groups.iter().zip(places.as_chunks::<LANES>().0) {
        if group.iter().fold(false, |any, value| any | (value.abs() >= least[1])) {
            for (value, &place) in group.iter().zip(places) {
                if place > 0 && value.abs() >= least[1] {
                    last = last.max(Some(usize::from(place)));
                }
            }
        }
    }
    last
}

/// Levels that were chosen, in the order of the scan.
#[derive(Clone, Copy, Default)]
pub struct Chosen {
    /// Up to the last one that is not zero.
    pub count: usize,
    pub price: u32,
    /// How much less the squared error is than without any level.
    pub gain: f32,
}

impl LevelPrices {
    pub fn new(cdf: &mut CdfContext) -> Self {
        let groups = group_prices(cdf);
        let cdf = &cdf.coef;
        Self {
            tokens: std::array::from_fn(|class| {
                std::array::from_fn(|chroma| {
                    std::array::from_fn(|context| {
                        std::array::from_fn(|token| price_of(&cdf.base_tok[class][chroma][context], 3, token) as u16)
                    })
                })
            }),
            ends: std::array::from_fn(|class| {
                std::array::from_fn(|chroma| {
                    std::array::from_fn(|context| {
                        std::array::from_fn(|token| {
                            price_of(&cdf.eob_base_tok[class][chroma][context], 2, token) as u16
                        })
                    })
                })
            }),
            large: std::array::from_fn(|class| {
                std::array::from_fn(|chroma| {
                    std::array::from_fn(|context| large_prices(cdf.br_tok[class][chroma][context]))
                })
            }),
            groups,
        }
    }

    /// Chooses the levels of a block from the last one to the first, each by its error and its price in the contexts that the levels behind
    /// it leave. `known` is room to work in, and levels behind the chosen ones are left undefined. Wherever it is cheaper to have the last level here than all that were chosen behind it, those are dropped.
    pub fn choose(
        &self,
        cdf: &CdfContext,
        block: Block,
        coefficients: &[f32; MAX_COEFFICIENTS],
        scale: &Scale,
        (levels, known): (&mut [i16; MAX_COEFFICIENTS], &mut [u8; PADDED]),
    ) -> Chosen {
        let scan = block.scan();
        let scaled = |place: usize| coefficients[place].abs() * scale.inverse_steps[usize::from(place > 0)];
        let Some(first) = last_large(block.shape, coefficients, scale) else {
            return Chosen::default();
        };
        let (class, chroma) = (block.shape.class(), usize::from(block.is_chroma));
        let (tokens, ends) = (&self.tokens[class][chroma], &self.ends[class][chroma]);
        let large = &self.large[block.large_class()][chroma];
        let group_prices = &self.groups[chroma][usize::from(block.shape.across)][usize::from(block.shape.down)];
        let near = Neighbourhood::new(block.shape);
        let sign_price = {
            let cdf = &cdf.coef.dc_sign[chroma][usize::from(block.sign_context)];
            price_of(cdf, 1, usize::from(coefficients[0] < 0.0))
        };
        let (width, height) = block.shape.coded();
        known[..(width + 2) * height + 2].fill(0);
        let mut count = 0;
        let (mut price, mut gain) = (0_u32, 0.0_f32);
        for index in (0..=first).rev() {
            let place = usize::from(scan[index]);
            let ac = usize::from(place > 0);
            let size = scaled(place);
            let nearest = ((size + scale.rounding) as i32).min(MAX_LEVEL);
            levels[index] = 0;
            if nearest == 0 && count == 0 {
                continue;
            }
            // against a level of zero, in squared errors of samples
            let gain_of = |level: f32| (2.0 * size - level) * level * scale.energies[ac];
            let cost = |(_, price, gain): (i32, u32, f32)| scale.lambda * price as f32 - gain;
            let better = |a: (i32, u32, f32), b: (i32, u32, f32)| if cost(b) < cost(a) { b } else { a };
            let price_with = |level: i32, tokens: &[u16; TOKENS], large: &LargePrices| {
                let token = u32::from(tokens[level.min(3) as usize]);
                if level == 0 {
                    return token;
                }
                let sign = if ac == 0 {
                    sign_price + rest_price(level) - BIT
                } else {
                    rest_price(level)
                };
                token + sign + u32::from(large[level.min(LARGE) as usize])
            };
            let mut inner = (0, 0, 0.0);
            if count > 0 {
                let (low, high) = near.contexts(known, place);
                let option = |level: i32| {
                    (
                        level,
                        price_with(level, &tokens[low], &large[high]),
                        gain_of(level as f32),
                    )
                };
                inner = option(nearest);
                if nearest > 0 {
                    inner = better(inner, option(nearest - 1));
                }
            }
            // even without an error of its own the level would not make up for those behind it
            let is_worth_ending = count == 0 || -gain_of(size) < cost(inner) + scale.lambda * price as f32 - gain;
            if nearest > 0 && is_worth_ending {
                let end = &ends[block.end_context(index)];
                let end_tokens = [0, end[0], end[1], end[2]];
                let high = &large[near.end_large(place)];
                let end_price = group_prices[end_group(index)];
                let option = |level: i32| {
                    (
                        level,
                        end_price + price_with(level, &end_tokens, high),
                        gain_of(level as f32),
                    )
                };
                let mut outer = option(nearest);
                if nearest > 1 {
                    outer = better(outer, option(nearest - 1));
                }
                if count == 0 || cost(outer) < cost(inner) + scale.lambda * price as f32 - gain {
                    // the levels behind this place are no longer there
                    for (level, &place) in levels[index..count.max(index)].iter_mut().zip(&scan[index..]) {
                        *level = 0;
                        known[usize::from(place)] = 0;
                    }
                    count = index + 1;
                    (price, gain) = (0, 0.0);
                    inner = outer;
                }
            }
            price += inner.1;
            gain += inner.2;
            levels[index] = if coefficients[place] < 0.0 { -inner.0 } else { inner.0 } as i16;
            known[place] = kept(inner.0);
        }
        Chosen { count, price, gain }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoders::av1::engine::{
        cdf::default_cdf,
        coef::write_block,
        shape::Shape,
        transform::{Kind, TransformType},
    };

    #[test]
    fn prices_are_those_of_the_written_symbols() {
        let mut cdf = default_cdf(100);
        let prices = LevelPrices::new(&mut cdf);
        let scale = Scale {
            inverse_steps: [1.0; 2],
            energies: [1.0; 2],
            lambda: 0.0001,
            rounding: 0.5,
        };
        for (across, down) in [(0, 0), (0, 1), (1, 0), (2, 2), (3, 2), (3, 3), (4, 3), (4, 4)] {
            let block = Block {
                shape: Shape::new(across, down),
                is_chroma: true,
                is_inter: true,
                mode: 0,
                skip_context: 7,
                sign_context: 1,
            };
            for count in [1_usize, 2, 3, 9, 16] {
                let mut coefficients = [0.0; MAX_COEFFICIENTS];
                for (index, &place) in block.scan().iter().take(count).enumerate() {
                    coefficients[usize::from(place)] = ((index * 37 % 11) as f32 - 5.2) * (index % 3 + 1) as f32 * 3.0;
                }
                let mut levels = [0; MAX_COEFFICIENTS];
                let chosen = prices.choose(&cdf, block, &coefficients, &scale, (&mut levels, &mut [0; PADDED]));
                assert_eq!(chosen.count, count);
                let mut written = Price::default();
                let kind = TransformType(Kind::Dct, Kind::Dct);
                write_block(&mut written, &mut cdf, block, kind, &levels[..count]);
                let skip = price_of(&cdf.coef.skip[block.shape.class()][7], 1, 0);
                assert!(
                    (chosen.price + skip).abs_diff(written.total) < BIT,
                    "{across} {down} {count}: {} {}",
                    chosen.price + skip,
                    written.total
                );
            }
        }
    }
}
