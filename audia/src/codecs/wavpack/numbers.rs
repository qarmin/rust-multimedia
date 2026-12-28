//! The code of the numbers that prediction leaves over.
//!
//! Three levels follow the size of the numbers of a channel, so that a number lies below the first one in 5 of 7 cases, and so on. A number is written as the zone between these levels, in unary, and its place in the zone. Zones of two numbers are written together. Files that are not exact stop at a place that is near enough.

use super::{Fault, logarithm};
use crate::low_bits::LowBitReader;

const SENSELESS: Fault = "a block has a code that does not exist";

/// Levels with 4 bits behind the point.
#[derive(Debug, Clone, Copy, Default)]
struct Levels([u32; 3]);

impl Levels {
    /// Whether all numbers have been so small that zeros are counted.
    const fn is_silent(self) -> bool {
        let [first, _, _] = self.0;
        first < 2
    }

    /// The first number of a zone and how many there are in it. Moves the levels.
    #[inline(always)]
    fn zone(&mut self, zone: u32) -> (u32, u32) {
        let mut low = 0_u32;
        for (index, level) in (0..).zip(&mut self.0) {
            /// How slowly the first level moves; each further one is twice as fast.
            const SLOWNESS: u32 = 128;
            let slowness = SLOWNESS >> index;
            let size = (*level >> 4) + 1;
            if zone == index {
                *level = level.wrapping_sub((level.wrapping_add(slowness - 2) / slowness).wrapping_mul(2));
                return (low, size);
            }
            *level = level.wrapping_add((level.wrapping_add(slowness) / slowness).wrapping_mul(5));
            if index == 2 {
                // All zones from here on have the same size.
                return (low.wrapping_add((zone - 2).wrapping_mul(size)), size);
            }
            low = low.wrapping_add(size);
        }
        (low, 1)
    }
}

/// What is known about the next zone from the unary number that was read last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Carry {
    #[default]
    Nothing,
    /// It is the lowest one.
    Lowest,
    /// It is not the lowest one.
    Higher,
}

/// How exact the numbers of a hybrid file are.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Exactness {
    /// Whether the error depends on how loud the sound is.
    follows_level: bool,
    balances: bool,
    channels: [ChannelExactness; 2],
}

#[derive(Debug, Clone, Copy, Default)]
struct ChannelExactness {
    /// Mean of the logarithms of the last numbers, with 8 more bits.
    loudness: u32,
    /// With 16 bits behind the point, as the step.
    rate: u32,
    rate_step: u32,
    largest_error: u32,
}

impl ChannelExactness {
    const LOUDNESS_BITS: u32 = 8;

    const fn mean(self) -> u32 {
        self.loudness.wrapping_add(1 << (Self::LOUDNESS_BITS - 1)) >> Self::LOUDNESS_BITS
    }

    fn fade(&mut self) {
        self.loudness = self.loudness.wrapping_sub(self.mean());
    }

    const fn move_rate(&mut self) -> i32 {
        self.rate = self.rate.wrapping_add(self.rate_step);
        (self.rate >> 16).cast_signed()
    }
}

impl Exactness {
    pub(super) fn parse<const N: usize>(data: &[u8], follows_level: bool, balances: bool) -> Result<Self, Fault> {
        const WRONG: Fault = "a block describes its exactness in an unknown way";
        let mut exactness = Self {
            follows_level,
            balances,
            ..Self::default()
        };
        let mut words = data.as_chunks().0.iter().map(|&word| u16::from_le_bytes(word));
        let mut fill = |set: fn(&mut ChannelExactness, u16)| {
            exactness.channels.iter_mut().take(N).try_for_each(|channel| {
                set(channel, words.next()?);
                Some(())
            })
        };
        if follows_level {
            fill(|channel, word| channel.loudness = logarithm::to_number(word.into()).cast_unsigned()).ok_or(WRONG)?;
        }
        fill(|channel, word| channel.rate = u32::from(word) << 16).ok_or(WRONG)?;
        // Without steps the rates stay as they are.
        let _ = fill(|channel, word| {
            channel.rate_step = logarithm::to_number(word.cast_signed().into()).cast_unsigned();
        });
        Ok(exactness)
    }

    /// Computes the largest errors of the next numbers of all channels.
    fn advance<const N: usize>(&mut self) {
        const ONE: i32 = 0x100;
        let [first, second] = &mut self.channels;
        let mut rates = [first.move_rate(), if N == 2 { second.move_rate() } else { 0 }];
        if !self.follows_level {
            for (channel, rate) in self.channels.iter_mut().zip(rates) {
                channel.largest_error = logarithm::to_number(rate).cast_unsigned();
            }
            return;
        }
        let means = [first.mean().cast_signed(), second.mean().cast_signed()];
        if N == 2 && self.balances {
            let ([left, right], [left_mean, right_mean]) = (rates, means);
            let balance = (right_mean.wrapping_sub(left_mean).wrapping_add(right).wrapping_add(1)) >> 1;
            rates = if balance > left {
                [0, left * 2]
            } else if balance.wrapping_neg() > left {
                [left * 2, 0]
            } else {
                [left - balance, left + balance]
            };
        }
        for ((channel, rate), mean) in self.channels.iter_mut().zip(rates).zip(means) {
            let error = mean.wrapping_sub(rate);
            channel.largest_error = if error > -ONE {
                logarithm::to_number(error.wrapping_add(ONE)).cast_unsigned()
            } else {
                0
            };
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct Numbers {
    levels: [Levels; 2],
    carry: Carry,
    /// Zeros that are still to come, including the last one that was read.
    zeros: u32,
}

impl Numbers {
    pub(super) fn parse<const N: usize>(data: &[u8]) -> Result<Self, Fault> {
        const LEVELS: usize = 3;
        let (words, rest) = data.as_chunks();
        if words.len() != N * LEVELS || !rest.is_empty() {
            return Err("a block describes its levels in an unknown way");
        }
        let mut numbers = Self::default();
        let levels = numbers.levels.iter_mut().flat_map(|levels| &mut levels.0);
        for (level, &word) in levels.zip(words) {
            *level = logarithm::to_number(u16::from_le_bytes(word).into()).cast_unsigned();
        }
        Ok(numbers)
    }

    /// Fills `frames`, whose samples are `N` channels, with exact numbers or, given their exactness, with rounded ones.
    pub(super) fn read<const N: usize>(
        &mut self,
        reader: &mut LowBitReader<'_>,
        exactness: Option<&mut Exactness>,
        frames: &mut [[i32; N]],
    ) -> Result<(), Fault> {
        match exactness {
            None => _ = self.read_all::<N, false>(reader, Exactness::default(), frames)?,
            Some(exactness) => *exactness = self.read_all::<N, true>(reader, *exactness, frames)?,
        }
        if reader.is_overrun() {
            return Err("a block ends inside of its sound");
        }
        Ok(())
    }

    fn read_all<const N: usize, const IS_ROUNDED: bool>(
        &mut self,
        reader: &mut LowBitReader<'_>,
        mut exactness: Exactness,
        frames: &mut [[i32; N]],
    ) -> Result<Exactness, Fault> {
        for frame in frames {
            for (index, number) in frame.iter_mut().enumerate() {
                if self.carry == Carry::Nothing
                    && self.levels.iter().all(|levels| levels.is_silent())
                    && self.skip_zero(reader)?
                {
                    *number = 0;
                    if IS_ROUNDED && let Some(channel) = exactness.channels.get_mut(index) {
                        channel.fade();
                    }
                    continue;
                }
                let zone = self.read_zone(reader)?;
                if IS_ROUNDED && index == 0 {
                    exactness.advance::<N>();
                }
                let Some(levels) = self.levels.get_mut(index) else {
                    continue;
                };
                let (low, size) = levels.zone(zone);
                let size = if IS_ROUNDED && let Some(channel) = exactness.channels.get_mut(index) {
                    let size = read_rounded(reader, low, size, channel.largest_error);
                    if exactness.follows_level {
                        channel.fade();
                        channel.loudness = channel.loudness.wrapping_add(logarithm::of_number(size));
                    }
                    size
                } else {
                    low.wrapping_add(read_below(reader, size))
                }
                .cast_signed();
                *number = if reader.bit() { !size } else { size };
            }
        }
        Ok(exactness)
    }

    /// Whether the next number is one of several zeros in a row.
    fn skip_zero(&mut self, reader: &mut LowBitReader<'_>) -> Result<bool, Fault> {
        if self.zeros > 0 {
            self.zeros -= 1;
            return Ok(self.zeros > 0);
        }
        self.zeros = read_count(reader)?;
        if self.zeros > 0 {
            self.levels = Default::default();
        }
        Ok(self.zeros > 0)
    }

    #[inline(always)]
    fn read_zone(&mut self, reader: &mut LowBitReader<'_>) -> Result<u32, Fault> {
        /// So many ones are followed by the rest as a number.
        const MOST_ONES: u32 = 16;
        if self.carry == Carry::Lowest {
            self.carry = Carry::Nothing;
            return Ok(0);
        }
        let mut zones = reader.peek().trailing_ones();
        reader.skip(zones + 1);
        if zones >= MOST_ONES {
            if zones > MOST_ONES {
                return Err(SENSELESS);
            }
            zones += read_count(reader)?;
        }
        let zone = zones / 2 + u32::from(self.carry == Carry::Higher);
        self.carry = if zones % 2 == 1 { Carry::Higher } else { Carry::Lowest };
        Ok(zone)
    }
}

/// A number of any size: how many bits it has in unary, then all of them but the first one.
fn read_count(reader: &mut LowBitReader<'_>) -> Result<u32, Fault> {
    let bits = reader.peek().trailing_ones();
    if bits == u32::BITS {
        return Err(SENSELESS);
    }
    reader.skip(bits + 1);
    Ok(match bits {
        0 | 1 => bits,
        _ => reader.bits(bits - 1) | 1 << (bits - 1),
    })
}

/// A number below `count`. When this is no power of two, the lower numbers have one bit less.
#[inline(always)]
fn read_below(reader: &mut LowBitReader<'_>, count: u32) -> u32 {
    let last = count.wrapping_sub(1) & (u32::MAX >> 1);
    if last == 0 {
        return 0;
    }
    let low_bits = u32::BITS - 1 - last.leading_zeros();
    let short_ones = (2_u32 << low_bits).wrapping_sub(last + 1);
    let next = reader.peek();
    let number = next & ((1 << low_bits) - 1);
    if number < short_ones {
        reader.skip(low_bits);
        number
    } else {
        reader.skip(low_bits + 1);
        number * 2 - short_ones + (next >> low_bits & 1)
    }
}

/// Halves the zone until the error is small enough.
fn read_rounded(reader: &mut LowBitReader<'_>, low: u32, size: u32, largest_error: u32) -> u32 {
    const HIGHEST: u32 = u32::MAX >> 1;
    let mut high = low.wrapping_add(size - 1) & HIGHEST;
    let mut low = low & HIGHEST;
    high = high.max(low);
    if largest_error == 0 {
        return low.wrapping_add(read_below(reader, high - low + 1));
    }
    let middle = |low: u32, high: u32| (low + high).div_ceil(2);
    while high - low > largest_error {
        let place = middle(low, high);
        if reader.bit() {
            low = place;
        } else {
            high = place - 1;
        }
    }
    middle(low, high)
}
