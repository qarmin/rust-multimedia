//! What a frame codes, kept until its probabilities are chosen, and the price of it.

use std::sync::LazyLock;

use crate::encoders::{
    common::bool_coder::BoolEncoder,
    vp9::{
        coef::TAILS,
        probabilities::{COEFFICIENT_CONTEXTS, COUNT, NODES, Probabilities},
    },
};

/// Prices are in this part of a bit.
pub const PRICE_UNIT: f64 = 1.0 / 256.0;
const TAIL_NODES: usize = 8;

/// Price of a zero by its probability.
static PRICES: LazyLock<[u16; 257]> = LazyLock::new(|| {
    std::array::from_fn(|probability| (-(probability.max(1) as f64 / 256.0).log2() / PRICE_UNIT).round() as u16)
});

pub fn bit_price(bit: bool, probability: u8) -> u16 {
    let probability = usize::from(probability);
    PRICES[if bit { 256 - probability } else { probability }]
}

/// Takes the decisions that make up the syntax, each with the number of its probability in `Probabilities` or with a fixed one.
pub trait Sink {
    fn fixed(&mut self, bit: bool, probability: u8);
    /// Codes without counting.
    fn uncounted(&mut self, bit: bool, index: usize);
    /// Counts a decision that the decoder takes as made although nothing is coded.
    fn count(&mut self, _bit: bool, _index: usize) {}
    /// A bit of a coefficient above one, whose probability follows from the one of being one.
    fn tail(&mut self, bit: bool, not_one: usize, node: usize);

    fn put(&mut self, bit: bool, index: usize) {
        self.uncounted(bit, index);
        self.count(bit, index);
    }

    /// Writes down with a tree, whose probabilities start at `first`.
    fn tree(&mut self, tree: &[i8], first: usize, value: usize) {
        for (node, bit) in path(tree, value) {
            self.put(bit, first + node);
        }
    }

    fn fixed_tree(&mut self, tree: &[i8], probabilities: &[u8], value: usize) {
        for (node, bit) in path(tree, value) {
            self.fixed(bit, probabilities[node]);
        }
    }
}

/// The nodes on the way to a leaf of a tree of the specification, from the root on.
pub fn path(tree: &[i8], value: usize) -> impl Iterator<Item = (usize, bool)> {
    const LONGEST: usize = 10;
    let leaf = tree
        .iter()
        .position(|&entry| entry <= 0 && usize::from(entry.unsigned_abs()) == value);
    let mut steps = [(0, false); LONGEST];
    let mut start = LONGEST;
    let mut at = leaf;
    while let Some(place) = at {
        start -= 1;
        steps[start] = (place / 2, place % 2 == 1);
        let pair = place - place % 2;
        at = (pair > 0)
            .then(|| tree.iter().position(|&entry| usize::try_from(entry) == Ok(pair)))
            .flatten();
    }
    steps.into_iter().skip(start)
}

/// How often each probability met a zero and a one.
#[derive(Clone)]
pub struct Counts {
    pub bits: Vec<[u32; 2]>,
    /// By context of a coefficient and node.
    tails: Vec<[[u32; 2]; TAIL_NODES]>,
}

impl Default for Counts {
    fn default() -> Self {
        Self {
            bits: vec![[0; 2]; COUNT],
            tails: vec![[[0; 2]; TAIL_NODES]; COEFFICIENT_CONTEXTS],
        }
    }
}

const NOT_ONE: usize = 2;

impl Counts {
    pub fn add(&mut self, other: &Self) {
        let pairs = self.bits.iter_mut().zip(&other.bits);
        let tails = self.tails.as_flattened_mut().iter_mut().zip(other.tails.as_flattened());
        for (to, from) in pairs.chain(tails) {
            to[0] += from[0];
            to[1] += from[1];
        }
    }

    /// The price of the bits whose probabilities follow from this one.
    pub fn tail_price(&self, index: usize, probability: u8) -> u64 {
        if index % NODES != NOT_ONE {
            return 0;
        }
        let Some(counts) = self.tails.get(index / NODES) else {
            return 0;
        };
        let price = |([zeros, ones], node): (&[u32; 2], u8)| {
            u64::from(*zeros) * u64::from(bit_price(false, node)) + u64::from(*ones) * u64::from(bit_price(true, node))
        };
        counts.iter().zip(TAILS[usize::from(probability)]).map(price).sum()
    }
}

const BIT_SHIFT: u32 = 0;
const KIND_SHIFT: u32 = 1;
const VALUE_SHIFT: u32 = 3;
const FIXED: u32 = 0;
const ADAPTIVE: u32 = 1;
const TAIL: u32 = 2;

/// Keeps the decisions of a frame and counts them.
#[derive(Default)]
pub struct Recorder {
    symbols: Vec<u32>,
    pub counts: Counts,
}

impl Recorder {
    fn push(&mut self, kind: u32, value: usize, bit: bool) {
        self.symbols
            .push((value as u32) << VALUE_SHIFT | kind << KIND_SHIFT | u32::from(bit) << BIT_SHIFT);
    }

    /// Codes all of it with the final probabilities.
    pub fn write(&self, bits: &mut BoolEncoder, probabilities: &Probabilities) {
        for &symbol in &self.symbols {
            let value = (symbol >> VALUE_SHIFT) as usize;
            let probability = match symbol >> KIND_SHIFT & 3 {
                FIXED => value as u8,
                ADAPTIVE => probabilities.0[value],
                _ => TAILS[usize::from(probabilities.0[value / TAIL_NODES])][value % TAIL_NODES],
            };
            bits.put(symbol >> BIT_SHIFT & 1 == 1, probability);
        }
    }
}

impl Sink for Recorder {
    fn fixed(&mut self, bit: bool, probability: u8) {
        self.push(FIXED, usize::from(probability), bit);
    }

    fn uncounted(&mut self, bit: bool, index: usize) {
        self.push(ADAPTIVE, index, bit);
    }

    fn count(&mut self, bit: bool, index: usize) {
        self.counts.bits[index][usize::from(bit)] += 1;
    }

    fn tail(&mut self, bit: bool, not_one: usize, node: usize) {
        self.push(TAIL, not_one * TAIL_NODES + node, bit);
        self.counts.tails[not_one / NODES][node][usize::from(bit)] += 1;
    }
}

/// Adds up what the decisions would cost.
pub struct Price<'a> {
    pub probabilities: &'a Probabilities,
    pub total: u32,
}

impl<'a> Price<'a> {
    pub const fn new(probabilities: &'a Probabilities) -> Self {
        Self {
            probabilities,
            total: 0,
        }
    }
}

impl Sink for Price<'_> {
    fn fixed(&mut self, bit: bool, probability: u8) {
        self.total += u32::from(bit_price(bit, probability));
    }

    fn uncounted(&mut self, bit: bool, index: usize) {
        self.fixed(bit, self.probabilities.0[index]);
    }

    fn tail(&mut self, bit: bool, not_one: usize, node: usize) {
        let tail = TAILS[usize::from(self.probabilities.0[not_one])];
        self.fixed(bit, tail[node]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoders::vp9::tables::{INTRA_MODE_TREE, PARTITION_TREE, VECTOR_CLASS_TREE};

    #[test]
    fn paths_lead_to_their_leaves() {
        let trees: [(&[i8], usize); 3] = [(&PARTITION_TREE, 4), (&INTRA_MODE_TREE, 10), (&VECTOR_CLASS_TREE, 11)];
        for (tree, leaves) in trees {
            for value in 0..leaves {
                let mut at = 0;
                for (node, bit) in path(tree, value) {
                    assert_eq!(node, at / 2);
                    at = usize::try_from(tree[at + usize::from(bit)]).unwrap_or(usize::MAX);
                    if at == 0 {
                        at = usize::MAX;
                    }
                }
                assert_eq!(at, usize::MAX, "{value}");
            }
        }
    }
}
