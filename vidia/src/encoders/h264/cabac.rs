//! The binary arithmetic coder of H.264 (9.3.4) and the binarisation of the syntax elements (9.3.2, 9.3.3).

use std::sync::LazyLock;

use super::{
    bits::BitWriter,
    tables::{
        contexts::{CONTEXT_STARTS, CONTEXTS},
        small::{LAST_8X8, LEAST_RANGES, NEXT_STATE_LEAST, NEXT_STATE_MOST, SIGNIFICANT_8X8},
    },
};

const INITIAL_RANGE: u32 = 510;
const RANGE_MIN: u32 = 256;
const LOW_QUARTER: u32 = 256;
const LOW_HALF: u32 = 512;
const LOW_FULL: u32 = 1024;
const MAX_QP: i32 = 51;
const STATES: usize = 128;
/// Probability of the less probable symbol in state 0, and the factor from one state to the next (9.3.1.2).
const FIRST_PROBABILITY: f64 = 0.5;
const PROBABILITY_FACTOR: f64 = 0.949_217_148_932_598_7;

/// Context indices of the syntax elements (Table 9-34 and 9-39).
pub(super) mod ctx {
    pub(in super::super) const MB_TYPE_I: usize = 3;
    pub(in super::super) const MB_SKIP_P: usize = 11;
    pub(in super::super) const MB_TYPE_P: usize = 14;
    pub(in super::super) const MB_TYPE_INTRA_IN_P: usize = 17;
    pub(in super::super) const SUB_MB_TYPE: usize = 21;
    pub(in super::super) const MB_SKIP_B: usize = 24;
    pub(in super::super) const MB_TYPE_B: usize = 27;
    pub(in super::super) const MB_TYPE_INTRA_IN_B: usize = 32;
    pub(in super::super) const SUB_MB_TYPE_B: usize = 36;
    pub(in super::super) const REF_IDX: usize = 54;
    pub(in super::super) const MVD_X: usize = 40;
    pub(in super::super) const MVD_Y: usize = 47;
    pub(in super::super) const QP_DELTA: usize = 60;
    pub(in super::super) const TRANSFORM_8X8: usize = 399;
    pub(in super::super) const CHROMA_MODE: usize = 64;
    pub(in super::super) const PREV_INTRA4_FLAG: usize = 68;
    pub(in super::super) const REM_INTRA4: usize = 69;
    pub(in super::super) const CBP_LUMA: usize = 73;
    pub(in super::super) const CBP_CHROMA: usize = 77;
    pub(in super::super) const CODED_BLOCK: [usize; 5] = [85, 89, 93, 97, 101];
    pub(in super::super) const SIGNIFICANT: [usize; 5] = [105, 120, 134, 149, 152];
    pub(in super::super) const LAST: [usize; 5] = [166, 181, 195, 210, 213];
    pub(in super::super) const LEVEL: [usize; 5] = [227, 237, 247, 257, 266];
    pub(in super::super) const SIGNIFICANT_8X8: usize = 402;
    pub(in super::super) const LAST_8X8: usize = 417;
    pub(in super::super) const LEVEL_8X8: usize = 426;
}

/// Residual block categories of 4:2:0 (Table 9-42).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Category {
    LumaDc = 0,
    LumaAc = 1,
    Luma = 2,
    ChromaDc = 3,
    ChromaAc = 4,
}

pub(super) const CATEGORIES: usize = 5;

/// Contexts of the second and later bins of the levels, which are one fewer for the DC of chroma.
pub(super) fn level_context_more(category: Option<Category>, node: usize) -> usize {
    LEVEL_CONTEXT_MORE[node].min(if category == Some(Category::ChromaDc) { 8 } else { 9 })
}

/// Contexts of the significance map and of the last level at a position in the scan, relative to their first one.
pub(super) fn position_context(category: Category, position: usize) -> usize {
    if category == Category::ChromaDc {
        position.min(2)
    } else {
        position
    }
}

pub(super) const LEVEL_AFTER_ONE: [usize; 8] = [1, 2, 3, 3, 4, 5, 6, 7];
pub(super) const LEVEL_AFTER_MORE: [usize; 8] = [4, 4, 4, 4, 5, 6, 7, 7];
pub(super) const LEVEL_CONTEXT_ONE: [usize; 8] = [1, 2, 3, 4, 0, 0, 0, 0];
pub(super) const LEVEL_CONTEXT_MORE: [usize; 8] = [5, 5, 5, 5, 6, 7, 8, 9];
pub(super) const LEVEL_PREFIX_MAX: i32 = 14;
const MVD_PREFIX_MAX: u32 = 9;
const MVD_SUFFIX_ORDER: u32 = 3;

/// State of every context: twice the index of the probability, plus the more probable value.
#[derive(Debug, Clone)]
pub(super) struct Contexts([u8; CONTEXTS]);

impl Contexts {
    pub(super) fn new(qp: i32, intra: bool, init_idc: usize) -> Self {
        let qp = qp.clamp(0, MAX_QP);
        let table = &CONTEXT_STARTS[if intra { 0 } else { 1 + init_idc }];
        let mut states = [0_u8; CONTEXTS];
        for (state, &(slope, offset)) in states.iter_mut().zip(table) {
            // from 1 to 126: the first half stands for a more probable zero
            let start = (((i32::from(slope) * qp) >> 4) + i32::from(offset)).clamp(1, 126);
            *state = if start < 64 {
                2 * (63 - start)
            } else {
                2 * (start - 64) + 1
            } as u8;
        }
        Self(states)
    }

    /// Bits that the bin costs in the context.
    pub(super) fn price(&self, context: usize, bin: bool) -> f32 {
        PRICES[usize::from(self.0[context] ^ u8::from(bin))]
    }

    fn update(&mut self, context: usize, bin: bool) {
        let state = &mut self.0[context];
        *state = NEXT_STATES[usize::from(bin)][usize::from(*state)];
    }
}

/// The state after a bin of zero and of one (9.3.4.2).
static NEXT_STATES: [[u8; STATES]; 2] = {
    let mut next = [[0; STATES]; 2];
    let mut state = 0;
    while state < STATES {
        let (probability, likely) = (state / 2, state % 2);
        next[likely][state] = 2 * NEXT_STATE_MOST[probability] + likely as u8;
        // the less probable value becomes the more probable one when both were alike
        let after = if probability == 0 { 1 - likely } else { likely };
        next[1 - likely][state] = 2 * NEXT_STATE_LEAST[probability] + after as u8;
        state += 1;
    }
    next
};

/// Bits of the more (even places) and the less probable value (odd places) in every state.
static PRICES: LazyLock<[f32; STATES]> = LazyLock::new(|| {
    std::array::from_fn(|index| {
        let less_probable = FIRST_PROBABILITY * PROBABILITY_FACTOR.powi(index as i32 / 2);
        let probability = if index % 2 == 0 {
            1.0 - less_probable
        } else {
            less_probable
        };
        -probability.log2() as f32
    })
});

/// Where the bins of the syntax go: into the stream, into a sum of their prices or only into the states of the contexts.
pub(super) trait Sink {
    fn encode(&mut self, context: usize, bin: bool);
    fn bypass(&mut self, bin: bool);
    /// `end_of_slice_flag` and the like; a set bin ends the data.
    fn terminate(&mut self, bin: bool);
}

/// Adds up prices and leaves the contexts as they are.
pub(super) struct Counter<'a> {
    pub(super) contexts: &'a Contexts,
    pub(super) bits: f32,
}

impl<'a> Counter<'a> {
    pub(super) const fn new(contexts: &'a Contexts) -> Self {
        Self { contexts, bits: 0.0 }
    }
}

impl Sink for Counter<'_> {
    fn encode(&mut self, context: usize, bin: bool) {
        self.bits += self.contexts.price(context, bin);
    }

    fn bypass(&mut self, _: bool) {
        self.bits += 1.0;
    }

    fn terminate(&mut self, _: bool) {}
}

/// Moves the contexts as the coder would.
impl Sink for Contexts {
    fn encode(&mut self, context: usize, bin: bool) {
        self.update(context, bin);
    }

    fn bypass(&mut self, _: bool) {}

    fn terminate(&mut self, _: bool) {}
}

pub(super) struct Cabac {
    contexts: Contexts,
    pub(super) bits: BitWriter,
    low: u32,
    range: u32,
    first: bool,
    outstanding: u32,
}

impl Cabac {
    pub(super) fn new(contexts: Contexts) -> Self {
        Self {
            contexts,
            bits: BitWriter::default(),
            low: 0,
            range: INITIAL_RANGE,
            first: true,
            outstanding: 0,
        }
    }

    fn put_bit(&mut self, bit: bool) {
        if self.first {
            self.first = false;
        } else {
            self.bits.flag(bit);
        }
        while self.outstanding > 0 {
            self.bits.flag(!bit);
            self.outstanding -= 1;
        }
    }

    fn renormalise(&mut self) {
        while self.range < RANGE_MIN {
            if self.low < LOW_QUARTER {
                self.put_bit(false);
            } else if self.low >= LOW_HALF {
                self.low -= LOW_HALF;
                self.put_bit(true);
            } else {
                self.low -= LOW_QUARTER;
                self.outstanding += 1;
            }
            self.range <<= 1;
            self.low <<= 1;
        }
    }
}

impl Sink for Cabac {
    fn encode(&mut self, context: usize, bin: bool) {
        let state = self.contexts.0[context];
        let lps = u32::from(LEAST_RANGES[usize::from(state / 2)][((self.range >> 6) & 3) as usize]);
        self.range -= lps;
        if bin != (state & 1 == 1) {
            self.low += self.range;
            self.range = lps;
        }
        self.contexts.update(context, bin);
        self.renormalise();
    }

    fn bypass(&mut self, bin: bool) {
        self.low <<= 1;
        if bin {
            self.low += self.range;
        }
        if self.low >= LOW_FULL {
            self.put_bit(true);
            self.low -= LOW_FULL;
        } else if self.low < LOW_HALF {
            self.put_bit(false);
        } else {
            self.low -= LOW_HALF;
            self.outstanding += 1;
        }
    }

    /// The last bit of the flush is the stop bit of the NAL unit.
    fn terminate(&mut self, bin: bool) {
        self.range -= 2;
        if bin {
            self.low += self.range;
            self.range = 2;
            self.renormalise();
            self.put_bit((self.low >> 9) & 1 == 1);
            self.bits.put(((self.low >> 7) & 3) | 1, 2);
        } else {
            self.renormalise();
        }
    }
}

/// Exp-Golomb code of order `order` in bypass bins.
fn exp_golomb(sink: &mut impl Sink, mut value: u32, mut order: u32) {
    while value >= 1 << order {
        sink.bypass(true);
        value -= 1 << order;
        order += 1;
    }
    sink.bypass(false);
    while order > 0 {
        order -= 1;
        sink.bypass((value >> order) & 1 == 1);
    }
}

/// `coded_block_flag`, then the significance map and the levels of a block given in scan order.
pub(super) fn residual(sink: &mut impl Sink, category: Category, flag_context: usize, levels: &[i16]) -> bool {
    let last = levels.iter().rposition(|&level| level != 0);
    sink.encode(flag_context, last.is_some());
    let Some(last) = last else { return false };
    let kind = category as usize;
    for (position, &level) in levels.iter().enumerate().take(levels.len() - 1) {
        let increment = position_context(category, position);
        sink.encode(ctx::SIGNIFICANT[kind] + increment, level != 0);
        if level != 0 {
            sink.encode(ctx::LAST[kind] + increment, position == last);
            if position == last {
                break;
            }
        }
    }
    write_levels(sink, ctx::LEVEL[kind], &levels[..=last], Some(category));
    true
}

/// The levels of a block from the last one down: the magnitudes by context, then the signs.
fn write_levels(sink: &mut impl Sink, base: usize, levels: &[i16], category: Option<Category>) {
    let mut node = 0;
    for &level in levels.iter().rev().filter(|&&level| level != 0) {
        let magnitude = i32::from(level).abs() - 1;
        sink.encode(base + LEVEL_CONTEXT_ONE[node], magnitude > 0);
        if magnitude == 0 {
            node = LEVEL_AFTER_ONE[node];
        } else {
            let more = base + level_context_more(category, node);
            node = LEVEL_AFTER_MORE[node];
            for step in 1..LEVEL_PREFIX_MAX {
                sink.encode(more, magnitude > step);
                if magnitude <= step {
                    break;
                }
            }
            if magnitude >= LEVEL_PREFIX_MAX {
                exp_golomb(sink, (magnitude - LEVEL_PREFIX_MAX) as u32, 0);
            }
        }
        sink.bypass(level < 0);
    }
}

/// The significance map and the levels of a block of 8x8 samples, which has no `coded_block_flag`; it has a level.
pub(super) fn residual8(sink: &mut impl Sink, levels: &[i16; 64]) {
    let Some(last) = levels.iter().rposition(|&level| level != 0) else {
        return;
    };
    for (position, &level) in levels.iter().enumerate().take(levels.len() - 1) {
        let significant = usize::from(SIGNIFICANT_8X8[position]);
        sink.encode(ctx::SIGNIFICANT_8X8 + significant, level != 0);
        if level != 0 {
            sink.encode(ctx::LAST_8X8 + usize::from(LAST_8X8[position]), position == last);
            if position == last {
                break;
            }
        }
    }
    write_levels(sink, ctx::LEVEL_8X8, &levels[..=last], None);
}

/// One component of a motion vector difference; `neighbours` is the sum of the magnitudes of the two neighbours.
pub(super) fn motion_difference(sink: &mut impl Sink, base: usize, neighbours: u32, value: i32) {
    let increment = match neighbours {
        0..=2 => 0,
        3..=32 => 1,
        _ => 2,
    };
    let magnitude = value.unsigned_abs();
    sink.encode(base + increment, magnitude > 0);
    if magnitude == 0 {
        return;
    }
    let mut context = base + 3;
    for step in 1..MVD_PREFIX_MAX {
        sink.encode(context, magnitude > step);
        if magnitude <= step {
            break;
        }
        if step < 4 {
            context += 1;
        }
    }
    if magnitude >= MVD_PREFIX_MAX {
        exp_golomb(sink, magnitude - MVD_PREFIX_MAX, MVD_SUFFIX_ORDER);
    }
    sink.bypass(value < 0);
}
