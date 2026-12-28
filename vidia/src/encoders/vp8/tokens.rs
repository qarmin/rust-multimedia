//! The levels of a block as tokens (RFC 6386, section 13): writing, counting and the choice of the levels by rate and distortion.

use std::sync::LazyLock;

use crate::{
    decoders::vp8::tables::{COEFF_BANDS, COEFF_UPDATE_PROBS, DCT_CAT_BASE, PROB_DCT_CAT, TokenProbs},
    encoders::common::bool_coder::BoolEncoder,
};

const LENGTH: usize = 16;
const NODES: usize = 11;
const BANDS: usize = 8;
const CONTEXTS: usize = 3;
const KINDS: usize = 4;
/// Magnitudes with a price of their own; the last one stands for all that are larger.
const PRICED: usize = 68;
const EVEN: u8 = 128;
pub const LARGEST_LEVEL: i32 = 2047;

/// Levels of a block in the order of the scan.
pub type Levels = [i32; LENGTH];

/// First index of the token probabilities.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    LumaWithoutDc = 0,
    SecondLuma = 1,
    Chroma = 2,
    Luma = 3,
}

impl Kind {
    pub const fn first(self) -> usize {
        matches!(self, Self::LumaWithoutDc) as usize
    }
}

#[derive(Clone, Copy)]
struct Tree {
    kind: usize,
    band: usize,
    context: usize,
}

/// A decision of the token tree or one with a probability that never changes.
enum Symbol {
    Node(Tree, usize, bool),
    Fixed(u8, bool),
}

fn walk_magnitude(tree: Tree, magnitude: i32, emit: &mut impl FnMut(Symbol)) {
    let mut node = |index: usize, bit: bool| emit(Symbol::Node(tree, index, bit));
    node(1, true);
    node(2, magnitude > 1);
    if magnitude == 1 {
        return;
    }
    node(3, magnitude > 4);
    if magnitude <= 4 {
        node(4, magnitude > 2);
        if magnitude > 2 {
            node(5, magnitude == 4);
        }
        return;
    }
    let category = DCT_CAT_BASE
        .iter()
        .rposition(|&base| magnitude >= i32::from(base))
        .unwrap_or(0);
    node(6, category > 1);
    match category {
        0 | 1 => node(7, category == 1),
        2 | 3 => {
            node(8, false);
            node(9, category == 3);
        }
        _ => {
            node(8, true);
            node(10, category == 5);
        }
    }
    let extra = magnitude - i32::from(DCT_CAT_BASE[category]);
    let length = PROB_DCT_CAT[category].iter().take_while(|&&p| p != 0).count();
    for (index, &probability) in PROB_DCT_CAT[category][..length].iter().enumerate() {
        emit(Symbol::Fixed(probability, extra >> (length - 1 - index) & 1 != 0));
    }
}

/// All decisions of a block; returns whether there is any token besides the end.
fn walk(levels: &Levels, kind: Kind, mut context: usize, mut emit: impl FnMut(Symbol)) -> bool {
    let first = kind.first();
    let end = levels
        .iter()
        .rposition(|&level| level != 0)
        .map_or(first, |last| last + 1);
    let mut may_end = true;
    for (index, &level) in levels.iter().enumerate().take(end).skip(first) {
        let tree = Tree {
            kind: kind as usize,
            band: usize::from(COEFF_BANDS[index]),
            context,
        };
        if may_end {
            emit(Symbol::Node(tree, 0, true));
        }
        if level == 0 {
            emit(Symbol::Node(tree, 1, false));
        } else {
            walk_magnitude(tree, level.abs(), &mut emit);
            emit(Symbol::Fixed(EVEN, level < 0));
        }
        may_end = level != 0;
        context = level.abs().min(2) as usize;
    }
    if end < LENGTH {
        let tree = Tree {
            kind: kind as usize,
            band: usize::from(COEFF_BANDS[end]),
            context,
        };
        emit(Symbol::Node(tree, 0, false));
    }
    end > first
}

pub fn write(out: &mut BoolEncoder, probabilities: &TokenProbs, levels: &Levels, kind: Kind, context: usize) -> bool {
    walk(levels, kind, context, |symbol| match symbol {
        Symbol::Node(tree, node, bit) => out.put(bit, probabilities[tree.kind][tree.band][tree.context][node]),
        Symbol::Fixed(probability, bit) => out.put(bit, probability),
    })
}

/// How often every decision went each way.
pub struct Counts(Box<[[[[[u32; 2]; NODES]; CONTEXTS]; BANDS]; KINDS]>);

impl Counts {
    pub fn new() -> Self {
        Self(Box::new([[[[[0; 2]; NODES]; CONTEXTS]; BANDS]; KINDS]))
    }

    pub fn add(&mut self, levels: &Levels, kind: Kind, context: usize) -> bool {
        walk(levels, kind, context, |symbol| {
            if let Symbol::Node(tree, node, bit) = symbol {
                self.0[tree.kind][tree.band][tree.context][node][usize::from(bit)] += 1;
            }
        })
    }

    /// Writes the updates that save more bits than they cost and takes them over.
    pub fn update(&self, out: &mut BoolEncoder, probabilities: &mut TokenProbs) {
        const VALUE_BITS: f32 = 8.0;
        let counts = self.0.as_flattened().as_flattened().as_flattened();
        let updates = COEFF_UPDATE_PROBS.as_flattened().as_flattened().as_flattened();
        let probabilities = probabilities.as_flattened_mut().as_flattened_mut().as_flattened_mut();
        for ((probability, counts), &update) in probabilities.iter_mut().zip(counts).zip(updates) {
            let wanted = probability_of(*counts);
            let bits = |p: u8| counts[0] as f32 * price(p, false) + counts[1] as f32 * price(p, true);
            let extra = VALUE_BITS + price(update, true) - price(update, false);
            let is_better = bits(*probability) - bits(wanted) > extra;
            out.put(is_better, update);
            if is_better {
                out.literal(u32::from(wanted), 8);
                *probability = wanted;
            }
        }
    }
}

/// The probability of a decision being false.
pub fn probability_of([no, yes]: [u32; 2]) -> u8 {
    let all = u64::from(no) + u64::from(yes);
    (u64::from(no) * 256 + all / 2)
        .checked_div(all)
        .map_or(EVEN, |value| value.clamp(1, 255) as u8)
}

/// Bits of a decision.
pub fn price(probability: u8, bit: bool) -> f32 {
    static OF_FALSE: LazyLock<[f32; 257]> =
        LazyLock::new(|| std::array::from_fn(|probability| -(probability as f32 / 256.0).log2()));
    let of_false = usize::from(probability);
    OF_FALSE[if bit { 256 - of_false } else { of_false }]
}

#[derive(Clone, Copy)]
struct Prices {
    end: f32,
    /// That the block goes on, where it could have ended.
    more: f32,
    /// By magnitude, with the sign.
    levels: [f32; PRICED],
}

const NO_PRICES: Prices = Prices {
    end: 0.0,
    more: 0.0,
    levels: [0.0; PRICED],
};

/// Prices of the tokens with the probabilities of a frame.
pub struct Book(Vec<[[Prices; CONTEXTS]; BANDS]>);

impl Book {
    pub fn new(probabilities: &TokenProbs) -> Self {
        let mut book = vec![[[NO_PRICES; CONTEXTS]; BANDS]; KINDS];
        for (kind, bands) in book.iter_mut().enumerate() {
            for (band, contexts) in bands.iter_mut().enumerate() {
                for (context, prices) in contexts.iter_mut().enumerate() {
                    let nodes = &probabilities[kind][band][context];
                    prices.end = price(nodes[0], false);
                    prices.more = price(nodes[0], true);
                    prices.levels[0] = price(nodes[1], false);
                    for (magnitude, bits) in prices.levels.iter_mut().enumerate().skip(1) {
                        *bits = 1.0;
                        let tree = Tree { kind, band, context };
                        walk_magnitude(tree, magnitude as i32, &mut |symbol| {
                            *bits += match symbol {
                                Symbol::Node(_, node, bit) => price(nodes[node], bit),
                                Symbol::Fixed(probability, bit) => price(probability, bit),
                            };
                        });
                    }
                }
            }
        }
        Self(book)
    }

    /// The levels with the least squared error, in the units of the coefficients, and `lambda` for every bit; with that cost.
    pub fn choose(
        &self,
        coefficients: &[f32; LENGTH],
        steps: [i32; 2],
        kind: Kind,
        context: usize,
        lambda: f32,
    ) -> (Levels, f32) {
        let first = kind.first();
        let trees = &self.0[kind as usize];
        let sizes = coefficients.map(f32::abs);
        let nearest: [i32; LENGTH] = std::array::from_fn(|index| {
            let step = steps[usize::from(index > 0)] as f32;
            ((sizes[index] / step + 0.5) as i32).min(LARGEST_LEVEL)
        });
        // everything behind the last one that can become a level is zero
        let end = nearest[first..].iter().rposition(|&nearest| nearest > 0);
        let end = end.map_or(first, |last| first + last + 1);
        let mut rest: f32 = sizes[end..].iter().map(|size| size * size).sum();
        // the least cost from a position on, by the class of the token before it, and the level it takes there
        let mut costs = if end < LENGTH {
            let of_end = trees[usize::from(COEFF_BANDS[end])]
                .each_ref()
                .map(|prices| rest + lambda * prices.end);
            if end == first {
                return ([0; LENGTH], of_end[context]);
            }
            [f32::MAX, of_end[1], of_end[2]]
        } else {
            [0.0; CONTEXTS]
        };
        let mut choices = [[None; CONTEXTS]; LENGTH];
        let mut total = 0.0;
        for index in (first..end).rev() {
            let step = steps[usize::from(index > 0)];
            let (size, nearest) = (sizes[index], nearest[index]);
            let square = size * size;
            rest += square;
            let mut next = [0.0; CONTEXTS];
            let best = |context: usize, may_end: bool| {
                let prices = &trees[usize::from(COEFF_BANDS[index])][context];
                let more = if may_end { prices.more } else { 0.0 };
                let mut best = (square + lambda * (more + prices.levels[0]) + costs[0], Some(0));
                for magnitude in [nearest, nearest - 1] {
                    if magnitude > 0 {
                        let error = (size - (magnitude * step) as f32).powi(2);
                        let bits = more + prices.levels[(magnitude as usize).min(PRICED - 1)];
                        let cost = error + lambda * bits + costs[magnitude.min(2) as usize];
                        if cost < best.0 {
                            best = (cost, Some(magnitude));
                        }
                    }
                }
                let end = rest + lambda * prices.end;
                if may_end && end <= best.0 { (end, None) } else { best }
            };
            if index == first {
                (total, choices[index][context]) = best(context, true);
            } else {
                for (context, next) in next.iter_mut().enumerate() {
                    (*next, choices[index][context]) = best(context, context > 0);
                }
            }
            costs = next;
        }
        let mut levels = [0; LENGTH];
        let mut context = context;
        for index in first..LENGTH {
            let Some(magnitude) = choices[index][context] else {
                break;
            };
            levels[index] = if coefficients[index] < 0.0 {
                -magnitude
            } else {
                magnitude
            };
            context = magnitude.min(2) as usize;
        }
        (levels, total)
    }
}
