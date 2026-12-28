//! The tokens of the coefficients of a transform block, VP9 bitstream specification, sections 6.4.24 and 9.3.

use crate::encoders::vp9::{
    probabilities::{COEFFICIENT_CONTEXTS, NODES, Probabilities, coefficient_context},
    probability_tables::PARETO,
    scan_tables::{
        COL_SCAN_4X4, COL_SCAN_8X8, COL_SCAN_16X16, DEFAULT_SCAN_4X4, DEFAULT_SCAN_8X8, DEFAULT_SCAN_16X16,
        DEFAULT_SCAN_32X32, ROW_SCAN_4X4, ROW_SCAN_8X8, ROW_SCAN_16X16,
    },
    symbols::{Price, Sink, bit_price},
    types::{TransformSize, TransformType},
};

/// Coefficients of the largest transform.
pub const MAX_COEFFICIENTS: usize = 1024;
const BANDS_4X4: [u8; 16] = [0, 1, 1, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 5, 5, 5];
/// The first bands of larger transforms, all others are in the last one.
const BANDS_LARGE: [u8; 21] = [0, 1, 1, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4];
const LAST_BAND: usize = 5;

/// Order of the coefficients, each with the two neighbours before it that give its context.
struct Order<const N: usize> {
    scan: [u16; N],
    neighbours: [[u16; 2]; N],
}

/// Entropy falls faster along one direction in scans by column and by row, so their contexts look along it only.
const fn order<const N: usize>(scan: [u16; N], kind: TransformType) -> Order<N> {
    let side = N.isqrt();
    let mut neighbours = [[0; 2]; N];
    let mut index = 1;
    while index < N {
        let place = scan[index] as usize;
        let (above, left) = (place.wrapping_sub(side) as u16, place.wrapping_sub(1) as u16);
        neighbours[index] = match (place >= side, !place.is_multiple_of(side)) {
            (true, true) => match kind {
                TransformType::SineRows => [above, above],
                TransformType::SineColumns => [left, left],
                TransformType::Cosine | TransformType::Sine => [above, left],
            },
            (true, false) => [above, above],
            (false, _) => [left, left],
        };
        index += 1;
    }
    Order { scan, neighbours }
}

static ORDERS_4X4: [Order<16>; 3] = [
    order(DEFAULT_SCAN_4X4, TransformType::Cosine),
    order(ROW_SCAN_4X4, TransformType::SineColumns),
    order(COL_SCAN_4X4, TransformType::SineRows),
];
static ORDERS_8X8: [Order<64>; 3] = [
    order(DEFAULT_SCAN_8X8, TransformType::Cosine),
    order(ROW_SCAN_8X8, TransformType::SineColumns),
    order(COL_SCAN_8X8, TransformType::SineRows),
];
static ORDERS_16X16: [Order<256>; 3] = [
    order(DEFAULT_SCAN_16X16, TransformType::Cosine),
    order(ROW_SCAN_16X16, TransformType::SineColumns),
    order(COL_SCAN_16X16, TransformType::SineRows),
];
static ORDER_32X32: Order<1024> = order(DEFAULT_SCAN_32X32, TransformType::Cosine);

/// Scan, neighbours and bands.
type Path = (&'static [u16], &'static [[u16; 2]], &'static [u8]);

fn path(size: TransformSize, kind: TransformType) -> Path {
    let index = match kind {
        TransformType::Cosine | TransformType::Sine => 0,
        TransformType::SineColumns => 1,
        TransformType::SineRows => 2,
    };
    fn parts<const N: usize>(order: &'static Order<N>, bands: &'static [u8]) -> Path {
        (&order.scan, &order.neighbours, bands)
    }
    match size {
        TransformSize::T4x4 => parts(&ORDERS_4X4[index], &BANDS_4X4),
        TransformSize::T8x8 => parts(&ORDERS_8X8[index], &BANDS_LARGE),
        TransformSize::T16x16 => parts(&ORDERS_16X16[index], &BANDS_LARGE),
        TransformSize::T32x32 => parts(&ORDER_32X32, &BANDS_LARGE),
    }
}

/// Probabilities of the values above one, by the probability of one.
pub static TAILS: [[u8; 8]; 256] = tails();

const fn tails() -> [[u8; 8]; 256] {
    let mut tails = [[0; 8]; 256];
    let mut probability = 1;
    while probability < tails.len() {
        let row = (probability - 1) / 2;
        let mut node = 0;
        while node < 8 {
            tails[probability][node] = if probability % 2 == 1 {
                PARETO[row][node]
            } else {
                PARETO[row][node].midpoint(PARETO[row + 1][node])
            };
            node += 1;
        }
        probability += 1;
    }
    tails
}

/// Ranges of values: the smallest one and the probabilities of the bits added to it.
const CATEGORIES: [(i32, &[u8]); 6] = [
    (5, &[159]),
    (7, &[165, 145]),
    (11, &[173, 148, 140]),
    (19, &[176, 155, 140, 135]),
    (35, &[180, 157, 141, 134, 130]),
    (
        67,
        &[254, 254, 254, 252, 249, 243, 230, 196, 177, 153, 140, 133, 130, 129],
    ),
];

/// Of each further bit that deeper samples add in front of the last range.
const HIGH_BIT: u8 = 255;

/// Largest value that can be coded, with so many bits beyond 8.
const fn max_level(more_bits: u32) -> i32 {
    (1 << (13 + more_bits)) - 1
}

/// The bits that are added to the smallest value of a range, with their probabilities.
fn added_bits(category: usize, offset: i32, more_bits: u32) -> impl Iterator<Item = (bool, u8)> {
    let probabilities = CATEGORIES[category].1;
    let high = if category + 1 == CATEGORIES.len() {
        more_bits as usize
    } else {
        0
    };
    let probabilities = std::iter::repeat_n(HIGH_BIT, high).chain(probabilities.iter().copied());
    let count = high + CATEGORIES[category].1.len();
    probabilities
        .enumerate()
        .map(move |(index, probability)| ((offset >> (count - 1 - index)) & 1 != 0, probability))
}

/// Writes a value above one.
fn write_large(sink: &mut impl Sink, not_one: usize, value: i32, more_bits: u32) {
    if value < 5 {
        sink.tail(false, not_one, 0);
        sink.tail(value > 2, not_one, 1);
        if value > 2 {
            sink.tail(value == 4, not_one, 2);
        }
        return;
    }
    sink.tail(true, not_one, 0);
    let category = category(value);
    match category {
        0 | 1 => {
            sink.tail(false, not_one, 3);
            sink.tail(category == 1, not_one, 4);
        }
        2 | 3 => {
            sink.tail(true, not_one, 3);
            sink.tail(false, not_one, 5);
            sink.tail(category == 3, not_one, 6);
        }
        _ => {
            sink.tail(true, not_one, 3);
            sink.tail(true, not_one, 5);
            sink.tail(category == 5, not_one, 7);
        }
    }
    for (bit, probability) in added_bits(category, value - CATEGORIES[category].0, more_bits) {
        sink.fixed(bit, probability);
    }
}

fn category(value: i32) -> usize {
    CATEGORIES.iter().rposition(|&(base, _)| value >= base).unwrap_or(0)
}

/// What a value means for the contexts of later ones.
const fn class_of(magnitude: i32) -> u8 {
    match magnitude {
        0..=2 => magnitude as u8,
        3 | 4 => 3,
        5..=10 => 4,
        _ => 5,
    }
}

/// Which coefficients a transform block has.
#[derive(Clone, Copy)]
pub struct Kind {
    pub size: TransformSize,
    pub transform: TransformType,
    pub is_chroma: bool,
    pub is_inter: bool,
    /// Beyond the 8 of a sample.
    pub more_bits: u32,
}

impl Kind {
    pub fn scan(self) -> &'static [u16] {
        path(self.size, self.transform).0
    }

    /// Of the first coefficient of all bands.
    const fn first_context(self) -> usize {
        coefficient_context(self.size as usize, self.is_chroma, self.is_inter, 0, 0)
    }
}

const CONTEXTS_OF_BAND: usize = 6;

/// Writes the levels of a transform block, in the order of its scan up to the last one that is not zero.
pub fn write_block(sink: &mut impl Sink, kind: Kind, levels: &[i32], mut context: usize) {
    let (scan, neighbours, bands) = path(kind.size, kind.transform);
    let first = kind.first_context();
    let mut classes = [0_u8; MAX_COEFFICIENTS];
    let mut follows_zero = false;
    for (index, (&place, near)) in scan.iter().zip(neighbours).enumerate() {
        if index > 0 {
            let [first, second] = near.map(|near| classes[usize::from(near)]);
            context = usize::from((1 + first + second) >> 1);
        }
        let band = bands.get(index).map_or(LAST_BAND, |&band| usize::from(band));
        let node = (first + band * CONTEXTS_OF_BAND + context) * NODES;
        if !follows_zero {
            sink.put(index < levels.len(), node);
        }
        let Some(&level) = levels.get(index) else { break };
        let magnitude = level.abs();
        sink.put(magnitude != 0, node + 1);
        follows_zero = magnitude == 0;
        if follows_zero {
            continue;
        }
        sink.put(magnitude > 1, node + 2);
        if magnitude > 1 {
            write_large(sink, node + 2, magnitude, kind.more_bits);
        }
        sink.fixed(level < 0, 128);
        classes[usize::from(place)] = class_of(magnitude);
    }
}

/// Values up to four and the six ranges above.
const TOKENS: usize = 11;
/// Values whose price behind their token is kept.
const KEPT_VALUES: usize = 128;

const fn token(magnitude: i32) -> usize {
    match magnitude {
        0..=4 => magnitude as usize,
        5..=6 => 5,
        7..=10 => 6,
        11..=18 => 7,
        19..=34 => 8,
        35..=66 => 9,
        _ => 10,
    }
}

#[derive(Clone, Copy, Default)]
struct ContextPrices {
    /// Of there being no more coefficients or more.
    more: [u16; 2],
    tokens: [u16; TOKENS],
}

/// What the coefficients cost with the probabilities of a frame.
pub struct CoefficientPrices {
    contexts: Vec<ContextPrices>,
    /// Sign and the bits behind the token.
    values: [u16; KEPT_VALUES],
    more_bits: u32,
}

fn value_price(magnitude: i32, more_bits: u32) -> u16 {
    let sign = bit_price(false, 128);
    if magnitude < 5 {
        return if magnitude == 0 { 0 } else { sign };
    }
    let category = category(magnitude);
    added_bits(category, magnitude - CATEGORIES[category].0, more_bits)
        .fold(sign, |sum, (bit, probability)| sum + bit_price(bit, probability))
}

impl CoefficientPrices {
    pub fn new(probabilities: &Probabilities, more_bits: u32) -> Self {
        /// The smallest value of each token.
        const VALUES: [i32; TOKENS] = [0, 1, 2, 3, 4, 5, 7, 11, 19, 35, 67];
        let contexts = (0..COEFFICIENT_CONTEXTS)
            .map(|context| {
                let node = context * NODES;
                let more = probabilities.0[node];
                let tokens = VALUES.map(|value| {
                    let mut price = Price::new(probabilities);
                    price.put(value != 0, node + 1);
                    if value != 0 {
                        price.put(value > 1, node + 2);
                    }
                    if value > 1 {
                        write_large(&mut price, node + 2, value, more_bits);
                        price.total -= u32::from(value_price(value, more_bits) - bit_price(false, 128));
                    }
                    price.total as u16
                });
                ContextPrices {
                    more: [bit_price(false, more), bit_price(true, more)],
                    tokens,
                }
            })
            .collect();
        Self {
            contexts,
            values: std::array::from_fn(|magnitude| value_price(magnitude as i32, more_bits)),
            more_bits,
        }
    }

    fn value(&self, magnitude: i32) -> u32 {
        let known = self.values.get(magnitude as usize).copied();
        u32::from(known.unwrap_or_else(|| value_price(magnitude, self.more_bits)))
    }

    /// The price of a transform block without coefficients.
    pub fn empty(&self, kind: Kind, context: usize) -> u32 {
        u32::from(self.contexts[kind.first_context() + context].more[0])
    }

    /// The price of what `write_block` would write.
    #[cfg(test)]
    pub fn block(&self, kind: Kind, levels: &[i32], mut context: usize, classes: &mut [u8; MAX_COEFFICIENTS]) -> u32 {
        let (scan, neighbours, bands) = path(kind.size, kind.transform);
        let contexts = &self.contexts[kind.first_context()..];
        let mut price = 0;
        let mut follows_zero = false;
        for (index, ((&place, near), &level)) in scan.iter().zip(neighbours).zip(levels).enumerate() {
            if index > 0 {
                let [first, second] = near.map(|near| classes[usize::from(near)]);
                context = usize::from((1 + first + second) >> 1);
            }
            let band = bands.get(index).map_or(LAST_BAND, |&band| usize::from(band));
            let prices = &contexts[band * CONTEXTS_OF_BAND + context];
            let magnitude = level.abs();
            if !follows_zero {
                price += u32::from(prices.more[1]);
            }
            price += u32::from(prices.tokens[token(magnitude)]) + self.value(magnitude);
            follows_zero = magnitude == 0;
            classes[usize::from(place)] = class_of(magnitude);
        }
        if let (Some(near), false) = (neighbours.get(levels.len()), levels.is_empty()) {
            let [first, second] = near.map(|near| classes[usize::from(near)]);
            context = usize::from((1 + first + second) >> 1);
        }
        if levels.len() < scan.len() {
            let band = bands.get(levels.len()).map_or(LAST_BAND, |&band| usize::from(band));
            price += u32::from(contexts[band * CONTEXTS_OF_BAND + context].more[0]);
        }
        price
    }

    /// Chooses the levels of a block, one after the other in the order of the scan, by their error and their price in the contexts that the
    /// levels before them leave, and the place where they end.
    pub fn choose(
        &self,
        kind: Kind,
        coefficients: &[f32],
        last: usize,
        scale: &Scale,
        mut context: usize,
        (levels, classes): (&mut [i32; MAX_COEFFICIENTS], &mut [u8; MAX_COEFFICIENTS]),
    ) -> Chosen {
        let (scan, neighbours, bands) = path(kind.size, kind.transform);
        let contexts = &self.contexts[kind.first_context()..];
        let prices_at = |index: usize, context: usize| {
            let band = bands.get(index).map_or(LAST_BAND, |&band| usize::from(band));
            &contexts[band * CONTEXTS_OF_BAND + context]
        };
        let context_at = |classes: &[u8; MAX_COEFFICIENTS], index: usize| {
            let [first, second] = neighbours[index].map(|near| classes[usize::from(near)]);
            usize::from((1 + first + second) >> 1)
        };
        let mut best = Chosen {
            count: 0,
            price: u32::from(prices_at(0, context).more[0]),
            gain: 0.0,
        };
        let mut best_cost = scale.lambda * best.price as f32;
        let (mut price, mut gain) = (0_u32, 0.0_f32);
        let mut follows_zero = false;
        for (index, &place) in scan[..=last].iter().enumerate() {
            let place = usize::from(place);
            if index > 0 {
                context = context_at(classes, index);
            }
            let prices = prices_at(index, context);
            if !follows_zero {
                price += u32::from(prices.more[1]);
            }
            let ac = usize::from(place > 0);
            let coefficient = coefficients[place];
            let scaled = coefficient.abs() * scale.inverse_steps[ac];
            let nearest = ((scaled + scale.rounding) as i32).min(max_level(self.more_bits));
            let token_price = |level: i32| u32::from(prices.tokens[token(level)]) + self.value(level);
            // against a level of zero, in squared errors of samples
            let gain_of = |level: i32| {
                let level = level as f32;
                (2.0 * scaled - level) * level * scale.energies[ac]
            };
            let mut chosen = (nearest, token_price(nearest), gain_of(nearest));
            if nearest > 0 {
                let lower = (nearest - 1, token_price(nearest - 1), gain_of(nearest - 1));
                if scale.lambda * lower.1 as f32 - lower.2 < scale.lambda * chosen.1 as f32 - chosen.2 {
                    chosen = lower;
                }
            }
            let (level, level_price, level_gain) = chosen;
            price += level_price;
            gain += level_gain;
            levels[index] = if coefficient < 0.0 { -level } else { level };
            classes[place] = class_of(level);
            follows_zero = level == 0;
            if level > 0 {
                let end = if index + 1 < scan.len() {
                    u32::from(prices_at(index + 1, context_at(classes, index + 1)).more[0])
                } else {
                    0
                };
                let cost = scale.lambda * (price + end) as f32 - gain;
                if cost < best_cost {
                    best_cost = cost;
                    best = Chosen {
                        count: index + 1,
                        price: price + end,
                        gain,
                    };
                }
            }
        }
        best
    }
}

/// How the coefficients of a block relate to levels and errors, for the first one and all others.
pub struct Scale {
    pub inverse_steps: [f32; 2],
    /// Squared errors of samples for an error of one step.
    pub energies: [f32; 2],
    /// Price of `PRICE_UNIT` in squared errors.
    pub lambda: f32,
    /// Added before the size of a level is cut off; the smaller one next to it is tried as well.
    pub rounding: f32,
}

/// Levels that `CoefficientPrices::choose` found.
pub struct Chosen {
    /// Up to the last one that is not zero.
    pub count: usize,
    pub price: u32,
    /// How much less the squared error is than without any level.
    pub gain: f32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_are_those_of_the_written_symbols() {
        let probabilities = Probabilities::default();
        for (size, more_bits) in TransformSize::ALL.into_iter().flat_map(|size| [(size, 0), (size, 2)]) {
            let prices = CoefficientPrices::new(&probabilities, more_bits);
            let kind = Kind {
                size,
                transform: TransformType::Cosine,
                is_chroma: false,
                is_inter: true,
                more_bits,
            };
            for count in [0, 1, 2, 9, 15, 16] {
                let mut levels: Vec<i32> = (0..count)
                    .map(|index| (index * 37 % 11 - 5) * (index % 3) * 9)
                    .collect();
                if let Some(last) = levels.last_mut() {
                    *last = -(700 << (2 * more_bits));
                }
                let mut written = Price::new(&probabilities);
                write_block(&mut written, kind, &levels, 1);
                assert_eq!(
                    prices.block(kind, &levels, 1, &mut [0; MAX_COEFFICIENTS]),
                    written.total
                );
            }
        }
    }
}
