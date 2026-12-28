//! The probabilities that change from frame to frame, all in one row so that recording, counting, updating and adapting them needs no code
//! of its own for each kind. VP9 bitstream specification, sections 6.3 and 8.4.

use std::sync::LazyLock;

use crate::encoders::{
    common::bool_coder::BoolEncoder,
    vp9::{
        probability_tables as defaults,
        symbols::{Counts, bit_price},
        tables::UPDATE_ORDER,
    },
};

pub const NODES: usize = 3;
const BANDS: usize = 6;
const CONTEXTS: usize = 6;
/// Contexts of the first coefficient.
const DC_CONTEXTS: usize = 3;
const SIZES: usize = 4;
/// All contexts of the coefficients.
pub const COEFFICIENT_CONTEXTS: usize = SIZES * 2 * 2 * BANDS * CONTEXTS;
const TRANSFORM: usize = COEFFICIENT_CONTEXTS * NODES;
pub const SKIP: usize = TRANSFORM + SIZES * 2 * NODES;
const INTER_MODE: usize = SKIP + 3;
const INTERPOLATION: usize = INTER_MODE + 7 * NODES;
const REFERENCE_CONTEXTS: usize = 5;
pub const IS_INTER: usize = INTERPOLATION + 4 * 2;
const SINGLE_REFERENCE: usize = IS_INTER + 4;
const REFERENCE_COUNT: usize = SINGLE_REFERENCE + REFERENCE_CONTEXTS * 2;
const PAIRED_REFERENCE: usize = REFERENCE_COUNT + REFERENCE_CONTEXTS;
const LUMA_MODE: usize = PAIRED_REFERENCE + REFERENCE_CONTEXTS;
const INTRA_NODES: usize = 9;
const CHROMA_MODE: usize = LUMA_MODE + 4 * INTRA_NODES;
const PARTITION: usize = CHROMA_MODE + 10 * INTRA_NODES;
pub const VECTOR_JOINT: usize = PARTITION + 16 * NODES;
const VECTOR: usize = VECTOR_JOINT + NODES;
const AXIS: usize = 33;
pub const COUNT: usize = VECTOR + 2 * AXIS;

/// Number of a context of coefficients; its three probabilities (more coefficients, not zero, not one) start at three times that.
pub const fn coefficient_context(size: usize, is_chroma: bool, is_inter: bool, band: usize, context: usize) -> usize {
    (((size * 2 + is_chroma as usize) * 2 + is_inter as usize) * BANDS + band) * CONTEXTS + context
}

pub const fn transform(largest: usize, context: usize) -> usize {
    TRANSFORM + (largest * 2 + context) * NODES
}

pub const fn inter_mode(context: usize) -> usize {
    INTER_MODE + context * NODES
}

pub const fn interpolation(context: usize) -> usize {
    INTERPOLATION + context * 2
}

pub const fn single_reference(context: usize) -> usize {
    SINGLE_REFERENCE + context * 2
}

/// Of there being two references.
pub const fn reference_count(context: usize) -> usize {
    REFERENCE_COUNT + context
}

/// Of the first of two references not being the last frame.
pub const fn paired_reference(context: usize) -> usize {
    PAIRED_REFERENCE + context
}

pub const fn luma_mode(group: usize) -> usize {
    LUMA_MODE + group * INTRA_NODES
}

pub const fn chroma_mode(luma: usize) -> usize {
    CHROMA_MODE + luma * INTRA_NODES
}

pub const fn partition(context: usize) -> usize {
    PARTITION + context * NODES
}

/// Where the probabilities of one axis of a vector are.
#[derive(Clone, Copy)]
pub struct Axis {
    pub sign: usize,
    pub class: usize,
    pub class0_bit: usize,
    pub bits: usize,
    pub class0_fraction: usize,
    pub fraction: usize,
    pub class0_eighth: usize,
    pub eighth: usize,
}

pub const fn axis(index: usize) -> Axis {
    let sign = VECTOR + index * AXIS;
    Axis {
        sign,
        class: sign + 1,
        class0_bit: sign + 11,
        bits: sign + 12,
        class0_fraction: sign + 22,
        fraction: sign + 28,
        class0_eighth: sign + 31,
        eighth: sign + 32,
    }
}

#[derive(Clone)]
pub struct Probabilities(pub [u8; COUNT]);

impl Default for Probabilities {
    fn default() -> Self {
        let mut all = [0; COUNT];
        let mut put = |start: usize, values: &[u8]| all[start..start + values.len()].copy_from_slice(values);
        let coefficients = defaults::COEFFICIENT.as_flattened().as_flattened().as_flattened();
        put(0, coefficients.as_flattened().as_flattened());
        put(TRANSFORM, defaults::TX_SIZE.as_flattened().as_flattened());
        put(SKIP, &defaults::SKIP);
        put(INTER_MODE, defaults::INTER_MODE.as_flattened());
        put(INTERPOLATION, defaults::INTERP_FILTER.as_flattened());
        put(IS_INTER, &defaults::IS_INTER);
        put(SINGLE_REFERENCE, defaults::SINGLE_REF.as_flattened());
        put(REFERENCE_COUNT, &defaults::COMP_MODE);
        put(PAIRED_REFERENCE, &defaults::COMP_REF);
        put(LUMA_MODE, defaults::Y_MODE.as_flattened());
        put(CHROMA_MODE, defaults::UV_MODE.as_flattened());
        put(PARTITION, defaults::PARTITION.as_flattened());
        put(VECTOR_JOINT, &defaults::MV_JOINT);
        for index in 0..2 {
            let axis = axis(index);
            put(axis.sign, &[defaults::MV_SIGN[index]]);
            put(axis.class, &defaults::MV_CLASS[index]);
            put(axis.class0_bit, &[defaults::MV_CLASS0_BIT[index]]);
            put(axis.bits, &defaults::MV_BITS[index]);
            put(axis.class0_fraction, defaults::MV_CLASS0_FR[index].as_flattened());
            put(axis.fraction, &defaults::MV_FR[index]);
            put(axis.class0_eighth, &[defaults::MV_CLASS0_HP[index]]);
            put(axis.eighth, &[defaults::MV_HP[index]]);
        }
        Self(all)
    }
}

/// Probability that a possible update is absent.
const NO_UPDATE: u8 = 252;
/// Steps that lead to different probabilities.
const STEPS: usize = 254;

const fn recenter(value: i32, center: i32) -> i32 {
    if value > 2 * center {
        value
    } else if value & 1 == 1 {
        center - ((value + 1) >> 1)
    } else {
        center + (value >> 1)
    }
}

/// The probability that a decoder makes of another one and the number of a step.
const fn stepped(probability: usize, step: usize) -> u8 {
    let distance = UPDATE_ORDER[step] as i32;
    let center = probability as i32 - 1;
    let result = if center << 1 <= 255 {
        1 + recenter(distance, center)
    } else {
        255 - recenter(distance, 254 - center)
    };
    result as u8
}

/// The step from one probability to another.
static STEP_TO: LazyLock<Vec<[u8; 256]>> = LazyLock::new(|| {
    (0..256)
        .map(|from| {
            let mut steps = [0; 256];
            if from > 0 {
                for step in 0..STEPS {
                    steps[usize::from(stepped(from, step))] = step as u8;
                }
            }
            steps
        })
        .collect()
});

const fn step_bits(step: u8) -> u32 {
    match step {
        0..16 => 5,
        16..32 => 6,
        32..64 => 8,
        64..129 => 10,
        129.. => 11,
    }
}

fn write_step(bits: &mut BoolEncoder, step: u8) {
    let step = u32::from(step);
    match step {
        0..16 => bits.literal(step, 1 + 4),
        16..32 => bits.literal(0b10 << 4 | (step - 16), 2 + 4),
        32..64 => bits.literal(0b110 << 5 | (step - 32), 3 + 5),
        64..129 => bits.literal(0b111 << 7 | (step - 64), 3 + 7),
        129.. => {
            bits.literal(0b111 << 7 | (step + 1) >> 1, 3 + 7);
            bits.flag((step + 1) & 1 == 1);
        }
    }
}

const WHOLE_BIT: u32 = 256;

/// The probability of a zero that a frame showed.
fn measured([zeros, ones]: [u32; 2]) -> u8 {
    let total = u64::from(zeros) + u64::from(ones);
    ((u64::from(zeros) * 256 + (total >> 1)) / total.max(1)).clamp(1, 255) as u8
}

/// How a probability is written when it changes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Coding {
    /// As a step from the old one, which may be to any other.
    Step,
    /// As it is, in seven bits; only odd ones exist.
    Plain,
}

/// The better probability for the symbols of this frame and what it saves with its own price paid.
fn better(counts: &Counts, index: usize, old: u8, coding: Coding) -> Option<(u8, u32)> {
    let pair = counts.bits[index];
    let used = |probability: u8| {
        let price = u64::from(pair[0]) * u64::from(bit_price(false, probability))
            + u64::from(pair[1]) * u64::from(bit_price(true, probability));
        price + counts.tail_price(index, probability)
    };
    let wanted = measured(pair);
    if pair == [0, 0] || wanted == old {
        return None;
    }
    let before = used(old);
    let flag = u64::from(bit_price(true, NO_UPDATE) - bit_price(false, NO_UPDATE));
    let candidates = |distance: i32| [-1, 1].map(|sign| i32::from(wanted) + sign * distance);
    const REACH: i32 = 6;
    (0..=REACH)
        .flat_map(candidates)
        .filter(|&candidate| (1..=255).contains(&candidate) && candidate != i32::from(old))
        .filter_map(|candidate| {
            let candidate = if coding == Coding::Plain {
                candidate | 1
            } else {
                candidate
            } as u8;
            let own = match coding {
                Coding::Step => step_bits(STEP_TO[usize::from(old)][usize::from(candidate)]),
                Coding::Plain => 7,
            } * WHOLE_BIT;
            let after = used(candidate) + flag + u64::from(own);
            (after < before).then(|| (candidate, (before - after) as u32))
        })
        .max_by_key(|&(_, saved)| saved)
}

/// The compressed header, which moves the probabilities to those that suit the counted symbols of the frame where that pays.
pub fn write_updates(bits: &mut BoolEncoder, all: &mut Probabilities, counts: &Counts, is_key: bool, has_pairs: bool) {
    let update = |bits: &mut BoolEncoder, all: &mut Probabilities, range: std::ops::Range<usize>, coding: Coding| {
        for index in range {
            let old = all.0[index];
            let change = better(counts, index, old, coding);
            bits.put(change.is_some(), NO_UPDATE);
            if let Some((new, _)) = change {
                match coding {
                    Coding::Step => write_step(bits, STEP_TO[usize::from(old)][usize::from(new)]),
                    Coding::Plain => bits.literal(u32::from(new >> 1), 7),
                }
                all.0[index] = new;
            }
        }
    };
    for largest in 1..SIZES {
        for context in 0..2 {
            let start = transform(largest, context);
            update(bits, all, start..start + largest, Coding::Step);
        }
    }
    for size in 0..SIZES {
        let ranges = || {
            (0..4 * BANDS).map(move |index| {
                let start = coefficient_context(size, false, false, index, 0) * NODES;
                let contexts = if index % BANDS == 0 { DC_CONTEXTS } else { CONTEXTS };
                start..start + contexts * NODES
            })
        };
        let saved: u32 = ranges()
            .flatten()
            .filter_map(|index| better(counts, index, all.0[index], Coding::Step))
            .map(|(_, saved)| saved)
            .sum();
        let possible = ranges().map(|range| range.len()).sum::<usize>() as u32;
        let worth = saved > possible * u32::from(bit_price(false, NO_UPDATE));
        bits.flag(worth);
        if worth {
            for range in ranges() {
                update(bits, all, range, Coding::Step);
            }
        }
    }
    update(bits, all, SKIP..INTER_MODE, Coding::Step);
    if is_key {
        return;
    }
    update(bits, all, INTER_MODE..INTERPOLATION, Coding::Step);
    update(bits, all, INTERPOLATION..IS_INTER, Coding::Step);
    update(bits, all, IS_INTER..SINGLE_REFERENCE, Coding::Step);
    if has_pairs {
        // a decision by block
        bits.flag(true);
        bits.flag(true);
        update(bits, all, REFERENCE_COUNT..PAIRED_REFERENCE, Coding::Step);
    }
    update(bits, all, SINGLE_REFERENCE..REFERENCE_COUNT, Coding::Step);
    if has_pairs {
        update(bits, all, PAIRED_REFERENCE..LUMA_MODE, Coding::Step);
    }
    update(bits, all, LUMA_MODE..CHROMA_MODE, Coding::Step);
    update(bits, all, PARTITION..VECTOR_JOINT, Coding::Step);
    update(bits, all, VECTOR_JOINT..VECTOR, Coding::Plain);
    for axis in [axis(0), axis(1)] {
        update(bits, all, axis.sign..axis.class0_fraction, Coding::Plain);
    }
    for axis in [axis(0), axis(1)] {
        update(bits, all, axis.class0_fraction..axis.class0_eighth, Coding::Plain);
    }
    for axis in [axis(0), axis(1)] {
        update(bits, all, axis.class0_eighth..axis.eighth + 1, Coding::Plain);
    }
}

/// How fast probabilities follow the counts: the count from which on the influence does not grow and the influence there.
#[derive(Clone, Copy)]
struct Rate {
    saturation: u32,
    factor: u32,
}

const MODE_RATE: Rate = Rate {
    saturation: 20,
    factor: 128,
};
const COEFFICIENT_RATE: Rate = Rate {
    saturation: 24,
    factor: 112,
};
const COEFFICIENT_RATE_AFTER_KEY: Rate = Rate {
    saturation: 24,
    factor: 128,
};

/// The probabilities for the next frame: those `before` this one, moved towards what was counted in it, as the decoder does it.
pub fn adapted(
    used: &Probabilities,
    before: &Probabilities,
    counts: &Counts,
    is_key: bool,
    follows_key: bool,
) -> Probabilities {
    let mut result = before.clone();
    let mut merge = |range: std::ops::Range<usize>, rate: Rate| {
        for index in range {
            let pair = counts.bits[index];
            let total = pair[0] + pair[1];
            if total > 0 {
                let factor = rate.factor * total.min(rate.saturation) / rate.saturation;
                let old = u32::from(result.0[index]);
                result.0[index] = ((old * (256 - factor) + u32::from(measured(pair)) * factor + 128) >> 8) as u8;
            }
        }
    };
    let rate = if follows_key && !is_key {
        COEFFICIENT_RATE_AFTER_KEY
    } else {
        COEFFICIENT_RATE
    };
    merge(0..TRANSFORM, rate);
    if is_key {
        // a key frame uses them, but does not adapt them
        result.0[TRANSFORM..INTER_MODE].copy_from_slice(&used.0[TRANSFORM..INTER_MODE]);
    } else {
        merge(TRANSFORM..COUNT, MODE_RATE);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_probability_can_be_reached() {
        for from in 1..256 {
            for to in (1..=255_u8).filter(|&to| usize::from(to) != from) {
                assert_eq!(stepped(from, usize::from(STEP_TO[from][usize::from(to)])), to);
            }
        }
    }
}
