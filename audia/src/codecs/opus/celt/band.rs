//! The lines of one band: parts that get halved until a vector of pulses fits: RFC 6716, section 4.3.4.
#![expect(
    clippy::indexing_slicing,
    reason = "bands and blocks follow from the size of the frame"
)]

use super::{
    super::range::RangeDecoder,
    allocation::BIT,
    form::Spread,
    lines::{blocks_with_sound, gather, haar, merge, normalize, scatter, smear},
    pulses,
    tables::{POWERS, PULSE_COSTS, PULSE_PLACES, WIDTH_BITS},
};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;

/// A right angle, for the ratio of two parts.
const RIGHT_ANGLE: i32 = 1 << 14;
/// As much is kept of the bits that a part leaves over before the other one gets them.
const KEPT_BITS: i32 = 3 * BIT;

pub(super) struct Reader<'a, 'd> {
    pub(super) range: &'a mut RangeDecoder<'d>,
    pub(super) spread: Spread,
    pub(super) band: usize,
    pub(super) intensity: usize,
    /// Eighths of a bit.
    pub(super) left: i32,
    pub(super) seed: u32,
}

/// How the energy of a part is shared by its two halves, or by the middle and the side channel.
pub(super) struct Angle {
    pub(super) value: i32,
    pub(super) first: f32,
    pub(super) second: f32,
    /// How many more bits the second one needs than the first one.
    pub(super) lean: i32,
    pub(super) is_inverted: bool,
    pub(super) cost: i32,
}

/// The block that a part of a band belongs to.
#[derive(Clone, Copy)]
pub(super) struct Part {
    pub(super) bits: i32,
    pub(super) blocks: u32,
    /// Logarithm of the length in units of 2.5 ms, -1 for half of that.
    pub(super) doublings: i32,
    pub(super) gain: f32,
    /// Blocks of what is copied that have any sound.
    pub(super) filled: u32,
}

impl Reader<'_, '_> {
    /// Both channels of a band.
    pub(super) fn pair(
        &mut self,
        lines: &mut [&mut [f32]; 2],
        mut part: Part,
        change: i32,
        copy: Option<&mut [f32]>,
        out: Option<&mut [f32]>,
    ) -> u32 {
        let [left, right] = lines;
        let len = left.len();
        if len == 1 {
            left[0] = self.sign();
            right[0] = self.sign();
            if let Some(out) = out {
                out[0] = left[0];
            }
            return 1;
        }
        let all_filled = part.filled;
        let angle = self.angle(len, &mut part, None);
        let found;
        if len == 2 {
            // The side is at a right angle to the middle, so its sign is enough.
            let has_side = angle.value != 0 && angle.value != RIGHT_ANGLE;
            let side_bits = if has_side { BIT } else { 0 };
            self.left -= angle.cost + side_bits;
            let (middle, side) = if angle.value > RIGHT_ANGLE / 2 {
                (&mut **right, &mut **left)
            } else {
                (&mut **left, &mut **right)
            };
            let sign = if has_side && self.range.plain(1) == 1 {
                -1.0
            } else {
                1.0
            };
            let part = Part {
                bits: part.bits - side_bits,
                filled: all_filled,
                ..part
            };
            found = self.channel(middle, part, change, copy, out);
            side[0] = -sign * middle[1];
            side[1] = sign * middle[0];
            for (left, right) in left.iter_mut().zip(right.iter_mut()) {
                let (middle, side) = (angle.first * *left, angle.second * *right);
                *left = middle - side;
                *right = middle + side;
            }
        } else {
            self.left -= angle.cost;
            let (middle_bits, side_bits) = share(part.bits, angle.lean);
            let before = self.left;
            let middle = Part {
                bits: middle_bits,
                ..part
            };
            // Nothing is copied into the side.
            let side = Part {
                bits: side_bits,
                gain: angle.second,
                filled: part.filled >> part.blocks,
                ..part
            };
            found = if middle_bits >= side_bits {
                let found = self.channel(left, middle, change, copy, out);
                let more = self.left_over(middle_bits, before, angle.value != 0);
                found | self.channel(right, side.with(more), change, None, None)
            } else {
                let found = self.channel(right, side, change, None, None);
                let more = self.left_over(side_bits, before, angle.value != RIGHT_ANGLE);
                found | self.channel(left, middle.with(more), change, copy, out)
            };
            merge(left, right, angle.first);
        }
        if angle.is_inverted {
            right.iter_mut().for_each(|line| *line = -*line);
        }
        found
    }

    /// The band of one channel. `copy` gets changed, `out` gets the lines that other bands may copy.
    pub(super) fn channel(
        &mut self,
        lines: &mut [f32],
        mut part: Part,
        change: i32,
        mut copy: Option<&mut [f32]>,
        out: Option<&mut [f32]>,
    ) -> u32 {
        const DOUBLED: [u32; 16] = [
            0x00, 0x03, 0x0c, 0x0f, 0x30, 0x33, 0x3c, 0x3f, 0xc0, 0xc3, 0xcc, 0xcf, 0xf0, 0xf3, 0xfc, 0xff,
        ];
        let len = lines.len();
        if len == 1 {
            lines[0] = self.sign();
            if let Some(out) = out {
                out[0] = lines[0];
            }
            return 1;
        }
        let is_long = part.blocks == 1;
        // Neighbouring blocks are joined for a finer resolution of the frequencies.
        let joined = change.max(0) as u32;
        for step in 0..joined {
            if let Some(copy) = &mut copy {
                haar(copy, 1 << step);
            }
            part.filled = (0..4).fold(0, |all, block| {
                all | u32::from(part.filled >> (2 * block) & 3 != 0) << block
            });
        }
        part.blocks >>= joined;
        // Or they are split for a finer resolution in time.
        let mut splits = 0;
        while splits < change.min(0).unsigned_abs() && (len as u32 / part.blocks).is_multiple_of(2) {
            if let Some(copy) = &mut copy {
                haar(copy, part.blocks as usize);
            }
            part.filled |= part.filled << part.blocks;
            part.blocks *= 2;
            splits += 1;
        }
        let blocks = (part.blocks << joined) as usize;
        let is_mixed = part.blocks > 1;
        if is_mixed && let Some(copy) = &mut copy {
            gather(copy, blocks, is_long);
        }
        let mut found = self.part(lines, part, copy.as_deref());
        if is_mixed {
            scatter(lines, blocks, is_long);
        }
        for _ in 0..splits {
            part.blocks /= 2;
            found |= found >> part.blocks;
            haar(lines, part.blocks as usize);
        }
        for step in 0..joined {
            found = DOUBLED[found as usize & 0xf];
            haar(lines, 1 << step);
        }
        part.blocks <<= joined;
        if let Some(out) = out {
            let factor = (len as f32).sqrt();
            for (out, line) in out.iter_mut().zip(lines) {
                *out = factor * *line;
            }
        }
        found & ((1 << part.blocks) - 1)
    }

    /// A band or a part of it, which is split in two as long as its bits are too many for one vector.
    fn part(&mut self, lines: &mut [f32], part: Part, copy: Option<&[f32]>) -> u32 {
        const SPLIT_FROM: i32 = 12;
        let costs = &PULSE_COSTS[usize::from(PULSE_PLACES[(part.doublings + 1) as usize][self.band])..];
        let steps = usize::from(costs[0]);
        if part.doublings >= 0 && part.bits > i32::from(costs[steps]) + SPLIT_FROM && lines.len() > 2 {
            return self.halves(lines, part, copy);
        }

        // The number of pulses whose cost comes nearest.
        let wanted = part.bits - 1;
        let cost = |step: usize| if step == 0 { -1 } else { i32::from(costs[step]) };
        let (mut low, mut high) = (0, steps);
        for _ in 0..6 {
            let middle = (low + high).div_ceil(2);
            if i32::from(costs[middle]) >= wanted {
                high = middle;
            } else {
                low = middle;
            }
        }
        let mut step = if wanted - cost(low) <= i32::from(costs[high]) - wanted {
            low
        } else {
            high
        };
        while step > 0 && self.left < cost(step) + 1 {
            step -= 1;
        }
        self.left -= cost(step) + 1;
        if step > 0 {
            let sum = if step < 8 {
                step
            } else {
                (8 + step % 8) << (step / 8 - 1)
            };
            let squares = pulses::read(self.range, sum, lines);
            let found = blocks_with_sound(lines, part.blocks);
            let factor = part.gain / squares.sqrt();
            for line in &mut *lines {
                *line *= factor;
            }
            smear(lines, part.blocks as usize, sum, self.spread);
            return found;
        }

        let all = (1 << part.blocks) - 1;
        let filled = part.filled & all;
        if filled == 0 {
            lines.fill(0.0);
            return 0;
        }
        let found = if let Some(copy) = copy {
            const LITTLE: f32 = 1.0 / 256.0;
            for (line, copy) in lines.iter_mut().zip(copy) {
                let is_up = self.random() & 0x8000 != 0;
                *line = copy + if is_up { LITTLE } else { -LITTLE };
            }
            filled
        } else {
            for line in &mut *lines {
                *line = (self.random().cast_signed() >> 20) as f32;
            }
            all
        };
        normalize(lines, part.gain);
        found
    }

    fn halves(&mut self, lines: &mut [f32], mut part: Part, copy: Option<&[f32]>) -> u32 {
        let half = lines.len() / 2;
        let (first, second) = lines.split_at_mut(half);
        let (copy, second_copy) = copy.map(|copy| copy.split_at(half)).unzip();
        let blocks_before = part.blocks;
        part.doublings -= 1;
        if blocks_before == 1 {
            part.filled = part.filled & 1 | part.filled << 1;
        }
        part.blocks = blocks_before.div_ceil(2);
        let angle = self.angle(half, &mut part, Some(blocks_before));
        let mut lean = angle.lean;
        if blocks_before > 1 && angle.value % RIGHT_ANGLE != 0 {
            // A loud block hides what comes right after it, and less so what comes before.
            if angle.value > RIGHT_ANGLE / 2 {
                lean -= lean >> (4 - part.doublings);
            } else {
                lean = (lean + (((half as i32) * BIT) >> (5 - part.doublings))).min(0);
            }
        }
        let (first_bits, second_bits) = share(part.bits, lean);
        self.left -= angle.cost;
        let before = self.left;
        let first_part = Part {
            bits: first_bits,
            gain: part.gain * angle.first,
            ..part
        };
        let second_part = Part {
            bits: second_bits,
            gain: part.gain * angle.second,
            filled: part.filled >> part.blocks,
            ..part
        };
        let shift = blocks_before / 2;
        if first_bits >= second_bits {
            let found = self.part(first, first_part, copy);
            let more = self.left_over(first_bits, before, angle.value != 0);
            found | self.part(second, second_part.with(more), second_copy) << shift
        } else {
            let found = self.part(second, second_part, second_copy) << shift;
            let more = self.left_over(second_bits, before, angle.value != RIGHT_ANGLE);
            found | self.part(first, first_part.with(more), copy)
        }
    }

    /// Reads how two halves share their energy, or both channels when there is no number of blocks before a split.
    fn angle(&mut self, len: usize, part: &mut Part, split_blocks: Option<u32>) -> Angle {
        const OFFSET: i32 = 4;
        const OFFSET_OF_TWO: i32 = 16;
        let is_stereo = split_blocks.is_none();
        let log = WIDTH_BITS[self.band] + part.doublings * BIT;
        let is_two = is_stereo && len == 2;
        let offset = (log >> 1) - if is_two { OFFSET_OF_TWO } else { OFFSET };
        let steps = if is_stereo && self.band >= self.intensity {
            1
        } else {
            angle_steps(2 * len as i32 - 1 - i32::from(is_two), part.bits, offset, log)
        };
        let before = self.range.used_eighths();
        let mut value = 0;
        let mut is_inverted = false;
        if steps > 1 {
            let step = if is_stereo && len > 2 {
                self.stepped(steps)
            } else if is_stereo || split_blocks > Some(1) {
                self.range.number(steps + 1)
            } else {
                self.triangular(steps)
            };
            value = (step as i32 * RIGHT_ANGLE) / steps as i32;
        } else if is_stereo && part.bits > 2 * BIT && self.left > 2 * BIT {
            is_inverted = self.range.rare_bit(2);
        }
        let cost = (self.range.used_eighths() - before) as i32;
        part.bits -= cost;
        let all = (1 << part.blocks) - 1;
        let (first, second, lean) = match value {
            0 => {
                part.filled &= all;
                (32767, 0, -RIGHT_ANGLE)
            }
            RIGHT_ANGLE => {
                part.filled &= all << part.blocks;
                (0, 32767, RIGHT_ANGLE)
            }
            _ => {
                let (first, second) = (cosine(value), cosine(RIGHT_ANGLE - value));
                (
                    first,
                    second,
                    times((len as i32 - 1) << 7, logarithm(second) - logarithm(first)),
                )
            }
        };
        Angle {
            value,
            first: first as f32 / 32768.0,
            second: second as f32 / 32768.0,
            lean,
            is_inverted,
            cost,
        }
    }

    /// A number up to `last` whose lower half is three times as frequent.
    fn stepped(&mut self, last: u32) -> u32 {
        const WEIGHT: u32 = 3;
        let half = last / 2;
        let heavy = WEIGHT * (half + 1);
        self.range.choose(heavy + half, |place| {
            if place < heavy {
                let value = place / WEIGHT;
                (value, value * WEIGHT..(value + 1) * WEIGHT)
            } else {
                (half + 1 + place - heavy, place..place + 1)
            }
        })
    }

    /// A number up to `last`, those in the middle are the most frequent.
    fn triangular(&mut self, last: u32) -> u32 {
        let half = last / 2;
        let total = (half + 1) * (half + 1);
        self.range.choose(total, |place| {
            if place < half * (half + 1) / 2 {
                let value = ((8 * place + 1).isqrt() - 1) / 2;
                let start = value * (value + 1) / 2;
                (value, start..start + value + 1)
            } else {
                let value = (2 * (last + 1) - (8 * (total - place - 1) + 1).isqrt()) / 2;
                let width = last + 1 - value;
                let start = total - width * (width + 1) / 2;
                (value, start..start + width)
            }
        })
    }

    /// Bits that a part did not use, for the other one.
    const fn left_over(&self, given: i32, before: i32, is_wanted: bool) -> i32 {
        let unused = given - (before - self.left);
        if is_wanted && unused > KEPT_BITS {
            unused - KEPT_BITS
        } else {
            0
        }
    }

    /// A band with one line only has a sign.
    fn sign(&mut self) -> f32 {
        if self.left < BIT {
            return 1.0;
        }
        self.left -= BIT;
        if self.range.plain(1) == 1 { -1.0 } else { 1.0 }
    }

    const fn random(&mut self) -> u32 {
        self.seed = next_random(self.seed);
        self.seed
    }
}

impl Part {
    const fn with(self, more: i32) -> Self {
        Self {
            bits: self.bits + more,
            ..self
        }
    }
}

pub(super) const fn next_random(seed: u32) -> u32 {
    seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223)
}

fn share(bits: i32, lean: i32) -> (i32, i32) {
    let first = ((bits - lean) / 2).min(bits).max(0);
    (first, bits - first)
}

/// Steps of an angle: an even number, or 1 when there are too few bits.
fn angle_steps(freedom: i32, bits: i32, offset: i32, log: i32) -> u32 {
    let bits = ((bits + freedom * offset) / freedom)
        .min(bits - log - 4 * BIT)
        .min(8 * BIT);
    if bits < BIT / 2 {
        return 1;
    }
    let steps = POWERS[(bits % BIT) as usize] >> (14 - bits / BIT);
    (steps as u32).div_ceil(2) * 2
}

/// Product of two numbers with 15 bits behind the point.
const fn times(a: i32, b: i32) -> i32 {
    (a * b + (1 << 14)) >> 15
}

/// The cosine in whole numbers, because the number of bits depends on it.
const fn cosine(angle: i32) -> i32 {
    let square = (angle * angle + (1 << 12)) >> 13;
    let rest = times(square, 8277 + times(-626, square));
    1 + 32767 - square + times(square, rest - 7651)
}

/// The logarithm to the base 2 in units of 1/2048, but for a constant.
const fn logarithm(value: i32) -> i32 {
    let bits = u32::BITS - value.cast_unsigned().leading_zeros();
    let value = value << (15 - bits);
    ((bits as i32) << 11) + times(value, times(value, -2597) + 7932)
}
