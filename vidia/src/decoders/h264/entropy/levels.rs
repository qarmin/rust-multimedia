//! Transform blocks in CABAC, clause 9.3.3.1.3.

use super::{
    BlockKind, Levels,
    engine::{Engine, Run},
};
use crate::decoders::{
    common::with_avx2,
    h264::tables::small::{LAST_8X8, SIGNIFICANT_8X8},
};

/// First contexts of the elements of a transform block, tables 9-34 and 9-40.
#[derive(Clone, Copy)]
pub(super) struct BlockContexts {
    pub(super) coded: usize,
    /// Of frame and of field macroblocks.
    significant: [usize; 2],
    last: [usize; 2],
    level: usize,
}

const fn contexts(coded: usize, significant: [usize; 2], last: [usize; 2], level: usize) -> BlockContexts {
    BlockContexts {
        coded,
        significant,
        last,
        level,
    }
}

/// By `ctxBlockCat`.
pub(super) static BLOCK_CONTEXTS: [BlockContexts; 14] = [
    contexts(85, [105, 277], [166, 338], 227),
    contexts(85 + 4, [105 + 15, 277 + 15], [166 + 15, 338 + 15], 227 + 10),
    contexts(85 + 8, [105 + 29, 277 + 29], [166 + 29, 338 + 29], 227 + 20),
    contexts(85 + 12, [105 + 44, 277 + 44], [166 + 44, 338 + 44], 227 + 30),
    contexts(85 + 16, [105 + 47, 277 + 47], [166 + 47, 338 + 47], 227 + 39),
    contexts(1012, [402, 436], [417, 451], 426),
    contexts(460, [484, 776], [572, 864], 952),
    contexts(460 + 4, [484 + 15, 776 + 15], [572 + 15, 864 + 15], 952 + 10),
    contexts(460 + 8, [484 + 29, 776 + 29], [572 + 29, 864 + 29], 952 + 20),
    contexts(1012 + 4, [660, 675], [690, 699], 708),
    contexts(472, [528, 820], [616, 908], 982),
    contexts(472 + 4, [528 + 15, 820 + 15], [616 + 15, 908 + 15], 982 + 10),
    contexts(472 + 8, [528 + 29, 820 + 29], [616 + 29, 908 + 29], 982 + 20),
    contexts(1012 + 8, [718, 733], [748, 757], 766),
];

/// `ctxBlockCat` of table 9-42.
pub(super) const fn category(kind: BlockKind, plane: usize) -> usize {
    match (kind, plane) {
        (BlockKind::ChromaDc { .. }, _) => 3,
        (BlockKind::ChromaAc, _) => 4,
        (BlockKind::LumaDc, 0) => 0,
        (BlockKind::LumaAc, 0) => 1,
        (BlockKind::Luma, 0) => 2,
        (BlockKind::Large, 0) => 5,
        (BlockKind::LumaDc, _) => 2 + 4 * plane,
        (BlockKind::LumaAc, _) => 3 + 4 * plane,
        (BlockKind::Luma, _) => 4 + 4 * plane,
        (BlockKind::Large, _) => 5 + 4 * plane,
    }
}

/// The part of a level behind its prefix, clause 9.3.2.3 with `k` bits at first.
#[inline(always)]
pub(super) fn exponential(run: &mut Run<'_>, mut bits: u32, is_wrong: &mut bool) -> u32 {
    const MOST_BITS: u32 = 20;
    let mut value = 0;
    while run.bypass() {
        value += 1 << bits;
        bits += 1;
        if bits > MOST_BITS {
            *is_wrong = true;
            return 0;
        }
    }
    while bits > 0 {
        bits -= 1;
        value += u32::from(run.bypass()) << bits;
    }
    value
}

/// Places of the coefficients in a block with one context for each place.
#[inline(always)]
fn places(run: &mut Run<'_>, [significant, last]: [usize; 2], length: usize, places: &mut [u8; 64]) -> usize {
    let mut count = 0;
    for place in 0..length - 1 {
        if run.decide(significant + place) {
            places[count % 64] = place as u8;
            count += 1;
            if run.decide(last + place) {
                return count;
            }
        }
    }
    places[count % 64] = (length - 1) as u8;
    count + 1
}

#[inline(always)]
fn places_of_chroma(run: &mut Run<'_>, [significant, last]: [usize; 2], length: usize, places: &mut [u8; 64]) -> usize {
    const PLACES_FOR_A_BLOCK: usize = 4;
    let blocks = length / PLACES_FOR_A_BLOCK;
    let mut count = 0;
    for place in 0..length - 1 {
        let context = (place / blocks).min(2);
        if run.decide(significant + context) {
            places[count] = place as u8;
            count += 1;
            if run.decide(last + context) {
                return count;
            }
        }
    }
    places[count] = (length - 1) as u8;
    count + 1
}

#[inline(always)]
fn places_of_large(run: &mut Run<'_>, [significant, last]: [usize; 2], is_field: bool, places: &mut [u8; 64]) -> usize {
    let steps = &SIGNIFICANT_8X8[usize::from(is_field)];
    let mut count = 0;
    for (place, (&step, &last_step)) in steps.iter().zip(&LAST_8X8).enumerate() {
        if run.decide(significant + usize::from(step)) {
            places[count % 64] = place as u8;
            count += 1;
            if run.decide(last + usize::from(last_step)) {
                return count;
            }
        }
    }
    places[count % 64] = 63;
    count + 1
}

/// `coeff_abs_level_minus1` and the signs, from the last coefficient to the first.
#[inline(always)]
fn read_levels(run: &mut Run<'_>, base: usize, is_chroma_dc: bool, values: &mut [i32], is_wrong: &mut bool) {
    const LONGEST_PREFIX: u32 = 14;
    const OTHER_BINS: usize = 5;
    let most_large = if is_chroma_dc { 3 } else { 4 };
    let (mut ones, mut large) = (0, 0);
    for value in values.iter_mut().rev() {
        let context = if large > 0 { 0 } else { (1 + ones).min(4) };
        let mut level = 1;
        if run.decide(base + context) {
            let context = base + OTHER_BINS + large.min(most_large);
            level += 1;
            while level <= LONGEST_PREFIX && run.decide(context) {
                level += 1;
            }
            if level > LONGEST_PREFIX {
                level += exponential(run, 0, is_wrong);
            }
            large += 1;
        } else {
            ones += 1;
        }
        let level = level as i32;
        *value = if run.bypass() { -level } else { level };
    }
}

/// Reads the places and the levels of a block that has any, and returns their number.
#[inline(always)]
fn block_portable(
    engine: &mut Engine<'_>,
    kind: BlockKind,
    contexts: &BlockContexts,
    is_field: bool,
    levels: &mut Levels,
    is_wrong: &mut bool,
) -> usize {
    let bases = [contexts.significant, contexts.last].map(|bases| bases[usize::from(is_field)]);
    let mut progress = engine.run();
    let run = &mut progress;
    let count = match kind {
        BlockKind::Large => places_of_large(run, bases, is_field, &mut levels.places),
        BlockKind::ChromaDc { count } => places_of_chroma(run, bases, count.into(), &mut levels.places),
        BlockKind::LumaAc | BlockKind::ChromaAc => places(run, bases, 15, &mut levels.places),
        BlockKind::Luma | BlockKind::LumaDc => places(run, bases, 16, &mut levels.places),
    };
    let is_chroma_dc = matches!(kind, BlockKind::ChromaDc { .. });
    let values = &mut levels.values[..count.min(64)];
    read_levels(run, contexts.level, is_chroma_dc, values, is_wrong);
    let end = progress.end();
    engine.go_on(end);
    count
}

pub(super) fn block(
    engine: &mut Engine<'_>,
    kind: BlockKind,
    contexts: &BlockContexts,
    is_field: bool,
    levels: &mut Levels,
    is_wrong: &mut bool,
) -> usize {
    with_avx2!(
        block_portable(
            engine: &mut Engine<'_>,
            kind: BlockKind,
            contexts: &BlockContexts,
            is_field: bool,
            levels: &mut Levels,
            is_wrong: &mut bool,
        ) -> usize
    )
}
