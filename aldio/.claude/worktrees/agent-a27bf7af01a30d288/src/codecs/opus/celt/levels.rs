//! The levels of the bands, as logarithms to the base 2: RFC 6716, section 4.3.2.
#![expect(clippy::indexing_slicing, reason = "all indexes are bands or channels")]

use super::{
    super::range::RangeDecoder,
    BANDS, Shape,
    allocation::{Allocation, MOST_FINE_BITS},
    tables::{DIFFERENCES, FROM_LAST_FRAME, LOST_ALONE, LOST_IN_NEXT_BAND, THREE},
};

/// For each channel.
pub(super) type Levels = [[f32; BANDS]; 2];

/// Reads whole steps of 6 dB as differences to what the last frame and the band below let expect.
pub(super) fn read_coarse(range: &mut RangeDecoder<'_>, shape: Shape, is_alone: bool, levels: &mut Levels) {
    const LOWEST_LAST: f32 = -9.0;
    const LAPLACE_COST: u32 = 15;
    let models = &DIFFERENCES[shape.doublings][usize::from(is_alone)];
    let (from_last, lost) = if is_alone {
        (0.0, LOST_ALONE)
    } else {
        (FROM_LAST_FRAME[shape.doublings], LOST_IN_NEXT_BAND[shape.doublings])
    };
    let mut from_below = [0.0; 2];
    for band in shape.start..shape.end {
        for channel in 0..shape.channels {
            let left = range.all_bits().saturating_sub(range.used_bits());
            let difference = if left >= LAPLACE_COST {
                read_difference(range, models[band])
            } else if left >= 2 {
                [0, -1, 1][range.symbol_of::<2>(&THREE)]
            } else if left == 1 {
                -i32::from(range.even_bit())
            } else {
                -1
            } as f32;
            let level = &mut levels[channel][band];
            *level = from_last * level.max(LOWEST_LAST) + from_below[channel] + difference;
            from_below[channel] += difference - lost * difference;
        }
    }
}

/// Reads a number whose probability gets smaller by the same factor with every step away from zero.
fn read_difference(range: &mut RangeDecoder<'_>, (zero, decay): (u8, u8)) -> i32 {
    const TOTAL: u32 = 1 << 15;
    /// Numbers of each sign that have at least the smallest probability.
    const SURE: u32 = 16;
    let (zero, decay) = (u32::from(zero) << 7, u32::from(decay) << 6);
    range.choose(TOTAL, |place| {
        if place < zero {
            return (0, 0..zero);
        }
        let mut start = zero;
        let mut width = (((TOTAL - 2 * SURE - zero) * (TOTAL / 2 - decay)) >> 15) + 1;
        let mut size = 1;
        while width > 1 && place >= start + 2 * width {
            start += 2 * width;
            width = (((2 * width - 2) * decay) >> 15) + 1;
            size += 1;
        }
        if width == 1 {
            let steps = (place - start) / 2;
            size += steps as i32;
            start += 2 * steps;
        }
        // The negative number comes first.
        if place < start + width {
            (-size, start..(start + width).min(TOTAL))
        } else {
            (size, start + width..(start + 2 * width).min(TOTAL))
        }
    })
}

/// Reads the finer steps that the allocation gives to every band.
pub(super) fn read_fine(range: &mut RangeDecoder<'_>, shape: Shape, fine: &[i32; BANDS], levels: &mut Levels) {
    for band in shape.start..shape.end {
        let bits = fine[band] as u32;
        if bits == 0 {
            continue;
        }
        for channel in &mut levels[..shape.channels] {
            let step = range.plain(bits) as f32;
            channel[band] += (step + 0.5) / (1 << bits) as f32 - 0.5;
        }
    }
}

/// Uses the bits that are left at the end for one more step.
pub(super) fn read_last(range: &mut RangeDecoder<'_>, shape: Shape, allocation: &Allocation, levels: &mut Levels) {
    let mut left = range.all_bits().saturating_sub(range.used_bits());
    for is_second in [false, true] {
        for band in shape.start..shape.end {
            let fine = allocation.fine[band];
            if fine >= MOST_FINE_BITS || allocation.is_second[band] != is_second {
                continue;
            }
            if left < shape.channels as u32 {
                return;
            }
            for channel in &mut levels[..shape.channels] {
                let step = range.plain(1) as f32;
                channel[band] += (step - 0.5) / (2 << fine) as f32;
                left -= 1;
            }
        }
    }
}
