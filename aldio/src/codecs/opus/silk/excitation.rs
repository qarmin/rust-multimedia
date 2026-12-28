//! The pulses that excite the filters: RFC 6716, section 4.2.7.8.

#![expect(
    clippy::indexing_slicing,
    reason = "all places are inside of a block or below the number of symbols of a table"
)]

use super::{super::range::RangeDecoder, MAX_FRAME, tables as t};

const BLOCK: usize = 16;
/// Pulses that say that all samples of a block have one more low bit.
const MORE_BITS: usize = 17;

/// Reads the excitation of a frame, with 23 bits behind the point.
pub(super) fn read(range: &mut RangeDecoder<'_>, kind: usize, seed: u32, samples: usize) -> [i32; MAX_FRAME] {
    let is_voiced = kind / 2 == 2;
    let blocks = samples.div_ceil(BLOCK);
    let mut counts = [(0_usize, 0_u32); MAX_FRAME / BLOCK];
    let rate = range.symbol(t::RATE[usize::from(is_voiced)]);
    for (pulses, low_bits) in &mut counts[..blocks] {
        *pulses = range.symbol(t::PULSES[rate]);
        while *pulses == MORE_BITS {
            *low_bits += 1;
            *pulses = range.symbol(t::PULSES[if *low_bits < 10 { 9 } else { 10 }]);
        }
    }
    let mut values = [0_i32; MAX_FRAME];
    let (all, _) = values.as_chunks_mut::<BLOCK>();
    for (block, &(pulses, _)) in all.iter_mut().zip(&counts[..blocks]) {
        place_pulses(range, block, pulses);
    }
    for (block, &(_, low_bits)) in all.iter_mut().zip(&counts[..blocks]) {
        for value in block {
            for _ in 0..low_bits {
                *value = *value << 1 | range.symbol(t::LOW_BIT[0]) as i32;
            }
        }
    }
    for (block, &(pulses, _)) in all.iter_mut().zip(&counts[..blocks]) {
        let signs = t::SIGNS[kind * 7 + pulses.min(6)];
        for value in block.iter_mut().filter(|value| **value != 0) {
            if range.symbol(signs) == 0 {
                *value = -*value;
            }
        }
    }
    finish(&mut values[..samples], t::OFFSETS[kind], seed);
    values
}

/// Shares the pulses out between both halves, and so on.
fn place_pulses(range: &mut RangeDecoder<'_>, part: &mut [i32], pulses: usize) {
    if pulses == 0 {
        return;
    }
    let tables = match part.len() {
        16 => &t::SPLIT_16,
        8 => &t::SPLIT_8,
        4 => &t::SPLIT_4,
        2 => &t::SPLIT_2,
        _ => {
            part.fill(pulses as i32);
            return;
        }
    };
    let first = range.symbol(tables[pulses - 1]);
    let (left, right) = part.split_at_mut(part.len() / 2);
    place_pulses(range, left, first);
    place_pulses(range, right, pulses - first);
}

/// Moves the values away from zero and turns the signs of about half of them.
fn finish(values: &mut [i32], offset: i32, mut seed: u32) {
    const TOWARDS_ZERO: i32 = 20;
    for value in values {
        let raw = *value;
        seed = seed.wrapping_mul(196_314_165).wrapping_add(907_633_515);
        *value = (raw << 8) - raw.signum() * TOWARDS_ZERO + offset;
        if seed >> 31 == 1 {
            *value = -*value;
        }
        seed = seed.wrapping_add(raw as u32);
    }
}
