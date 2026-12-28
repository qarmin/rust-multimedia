//! What a block leaves out of samples of 32 bits before it codes them: low bits of integers, and the way from integers to floating point.

use super::Fault;
use crate::low_bits::LowBitReader;

const TOO_SHORT: Fault = "a block ends inside of its low bits";
const WRONG_CHECKSUM: Fault = "the checksum of the low bits of a block is wrong";
const LIMIT_BITS: u32 = 5;

/// Low bits that are written one after the other, with a checksum in front.
#[derive(Debug, Clone, Copy)]
pub(super) struct LowBits<'a> {
    checksum: u32,
    reader: LowBitReader<'a>,
    /// Whether limits precede the bits.
    is_limited: bool,
}

impl<'a> LowBits<'a> {
    pub(super) fn parse(data: &'a [u8], is_limited: bool) -> Result<Self, Fault> {
        let (&checksum, bits) = data.split_first_chunk().ok_or("a block has too few low bits")?;
        Ok(Self {
            checksum: u32::from_le_bytes(checksum),
            reader: LowBitReader::new(bits),
            is_limited,
        })
    }

    fn limit(&mut self) -> u32 {
        if self.is_limited {
            self.reader.bits(LIMIT_BITS)
        } else {
            0
        }
    }

    fn finish(self, checksum: u32) -> Result<(), Fault> {
        if self.reader.is_overrun() {
            Err(TOO_SHORT)
        } else if checksum != self.checksum {
            Err(WRONG_CHECKSUM)
        } else {
            Ok(())
        }
    }
}

/// What the lowest bits of all samples of a block have in common.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Common {
    #[default]
    Zeros,
    Ones,
    /// All are equal to the lowest bit that is coded.
    Same,
}

/// The low bits of integers.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct IntegerForm {
    /// Bits that stand in [`LowBits`].
    sent: u32,
    common: Common,
    common_bits: u32,
}

impl IntegerForm {
    pub(super) fn parse(data: &[u8]) -> Result<Self, Fault> {
        let &[sent, zeros, ones, same] = data else {
            return Err("a block describes its low bits in an unknown way");
        };
        let bits = |byte: u8| u32::from(byte) & (i32::BITS - 1);
        let (common, common_bits) = match (bits(zeros), bits(ones), bits(same)) {
            (0, 0, same) => (Common::Same, same),
            (0, ones, _) => (Common::Ones, ones),
            (zeros, _, _) => (Common::Zeros, zeros),
        };
        Ok(Self {
            sent: bits(sent),
            common,
            common_bits,
        })
    }

    /// Puts the low bits below the samples. Returns by how much they still have to be shifted.
    pub(super) fn add(
        mut self,
        samples: &mut [i32],
        low_bits: Option<LowBits<'_>>,
        width: u32,
        is_rounded: bool,
        mut shift: u32,
    ) -> Result<u32, Fault> {
        if let Some(mut low_bits) = low_bits {
            let most_bits = low_bits.limit();
            let mut checksum = u32::MAX;
            for sample in samples {
                *sample = self.add_common(self.add_sent(*sample, most_bits, &mut low_bits.reader));
                let [low, high] = [sample.cast_unsigned() & 0xffff, sample.cast_unsigned() >> 16];
                checksum = checksum.wrapping_mul(9).wrapping_add(low * 3).wrapping_add(high);
            }
            low_bits.finish(checksum)?;
        } else if self.sent > 0 {
            // Without their bits the samples are only near.
            shift += self.sent + self.common_bits;
        } else if self.common_bits > 0 {
            /// Rounded samples of 32 bits keep so many bits free, because they may get too large.
            const FREE_BITS: u32 = 8;
            if is_rounded && width == i32::BITS {
                let free = FREE_BITS.saturating_sub(shift).min(self.common_bits);
                self.common_bits -= free;
                shift += free;
            }
            for sample in samples {
                *sample = self.add_common(*sample);
            }
        }
        Ok(shift)
    }

    #[inline(always)]
    fn add_sent(self, sample: i32, most_bits: u32, reader: &mut LowBitReader<'_>) -> i32 {
        let mut sent = self.sent;
        if most_bits > 0 {
            // Only so many bits in all, those of loud samples are cut off.
            let size = if sample < 0 { !sample } else { sample };
            let bits = u32::BITS - size.cast_unsigned().leading_zeros() + sent;
            sent -= bits.saturating_sub(most_bits).min(sent);
        }
        let with_low = sample.cast_unsigned() << sent | reader.bits(sent);
        (with_low << (self.sent - sent)).cast_signed()
    }

    #[inline(always)]
    fn add_common(self, sample: i32) -> i32 {
        let bits = self.common_bits;
        match self.common {
            Common::Zeros => sample << bits,
            Common::Ones => (sample.wrapping_add(1) << bits).wrapping_sub(1),
            Common::Same => {
                let lowest = sample & 1;
                (sample.wrapping_add(lowest) << bits).wrapping_sub(lowest)
            }
        }
    }
}

mod float_flag {
    /// Bits below the integer are ones.
    pub(super) const ONES: u8 = 1;
    /// One bit tells what all of them are.
    pub(super) const SAME: u8 = 1 << 1;
    /// They are written.
    pub(super) const SENT: u8 = 1 << 2;
    /// Where the integer is zero, the number may be another one.
    pub(super) const TINY: u8 = 1 << 3;
    pub(super) const NEGATIVE_ZEROS: u8 = 1 << 4;
}

const MANTISSA_BITS: u32 = 23;
const HIDDEN_BIT: u32 = 1 << MANTISSA_BITS;
const EXPONENT_BITS: u32 = 8;
const HIGHEST_EXPONENT: u32 = (1 << EXPONENT_BITS) - 1;

/// How samples of 32 bits of floating point became integers of up to 24 bits with a common exponent.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct FloatForm {
    flags: u8,
    shift: u32,
    /// Of the integers with 24 bits.
    exponent: u32,
}

/// The parts of a number.
#[derive(Debug, Clone, Copy, Default)]
struct Float {
    is_negative: bool,
    exponent: u32,
    mantissa: u32,
}

impl Float {
    const fn mantissa(self) -> u32 {
        self.mantissa & (HIDDEN_BIT - 1)
    }

    const fn exponent(self) -> u32 {
        self.exponent & HIGHEST_EXPONENT
    }

    fn to_bits(self) -> u32 {
        u32::from(self.is_negative) << 31 | self.exponent() << MANTISSA_BITS | self.mantissa()
    }
}

/// Limits of how many of the bits below an integer are written.
#[derive(Debug, Clone, Copy)]
struct FloatLimits {
    least_zeros: u32,
    most_bits: u32,
}

impl FloatForm {
    pub(super) fn parse(data: &[u8]) -> Result<Self, Fault> {
        let &[flags, shift, exponent, _] = data else {
            return Err("a block describes its floating point in an unknown way");
        };
        Ok(Self {
            flags,
            shift: u32::from(shift) & (i32::BITS - 1),
            exponent: exponent.into(),
        })
    }

    const fn has(self, flag: u8) -> bool {
        self.flags & flag != 0
    }

    /// Turns integers into the bits of floating point.
    pub(super) fn apply(self, samples: &mut [i32], low_bits: Option<LowBits<'_>>) -> Result<(), Fault> {
        let Some(mut low_bits) = low_bits else {
            for sample in samples {
                *sample = self.nearest(*sample).to_bits().cast_signed();
            }
            return Ok(());
        };
        let limits = FloatLimits {
            least_zeros: low_bits.limit(),
            most_bits: low_bits.limit(),
        };
        let mut checksum = u32::MAX;
        for sample in samples {
            let float = self.exact(*sample, limits, &mut low_bits.reader);
            let parts = [
                (float.mantissa(), 9),
                (float.exponent(), 3),
                (float.is_negative.into(), 1),
            ];
            checksum = parts.iter().fold(checksum.wrapping_mul(27), |sum, &(part, factor)| {
                sum.wrapping_add(part * factor)
            });
            *sample = float.to_bits().cast_signed();
        }
        low_bits.finish(checksum)
    }

    /// Without the bits that were left out.
    fn nearest(self, sample: i32) -> Float {
        if sample == 0 {
            return Float::default();
        }
        let shifted = sample << self.shift;
        let mut size = shifted.unsigned_abs();
        let mut exponent = self.exponent;
        // Rounding may have made it too large.
        let excess = (u32::BITS - size.leading_zeros()).saturating_sub(MANTISSA_BITS + 1);
        if excess > 0 {
            size >>= excess;
            exponent += excess;
        } else {
            let missing;
            (size, exponent, missing) = normalize(size, exponent);
            if self.has(float_flag::ONES) {
                size |= (1 << missing) - 1;
            }
        }
        Float {
            is_negative: shifted < 0,
            exponent,
            mantissa: size,
        }
    }

    fn exact(self, sample: i32, limits: FloatLimits, reader: &mut LowBitReader<'_>) -> Float {
        /// Below it a number that became zero can only have the exponent 0.
        const LEAST_EXPONENT_OF_TINY: u32 = 25;
        if sample == 0 {
            let mut float = Float::default();
            if self.has(float_flag::TINY) {
                if reader.bit() {
                    float.mantissa = reader.bits(MANTISSA_BITS);
                    if self.exponent >= LEAST_EXPONENT_OF_TINY {
                        float.exponent = reader.bits(EXPONENT_BITS);
                    }
                    float.is_negative = reader.bit();
                } else if self.has(float_flag::NEGATIVE_ZEROS) {
                    float.is_negative = reader.bit();
                }
            }
            return float;
        }
        let shifted = sample << self.shift;
        let is_negative = shifted < 0;
        let size = shifted.unsigned_abs();
        if size == 2 * HIDDEN_BIT {
            // Infinite, or not a number.
            let mantissa = if reader.bit() { reader.bits(MANTISSA_BITS) } else { 0 };
            return Float {
                is_negative,
                exponent: HIGHEST_EXPONENT,
                mantissa,
            };
        }
        let (mut size, exponent, missing) = normalize(size, self.exponent);
        if missing > 0 {
            let ones = (1 << missing) - 1;
            if self.has(float_flag::ONES) || self.has(float_flag::SAME) && reader.bit() {
                size |= ones;
            } else if self.has(float_flag::SENT) {
                let mut zeros = if limits.most_bits > 0 {
                    missing.saturating_sub(limits.most_bits)
                } else {
                    0
                };
                zeros = zeros.max(limits.least_zeros.min(missing));
                size |= reader.bits(missing - zeros) << zeros;
            }
        }
        Float {
            is_negative,
            exponent,
            mantissa: size,
        }
    }
}

/// Moves the highest bit to its place as far as the exponent allows. Returns the number, its exponent and by how many bits it was moved.
fn normalize(size: u32, exponent: u32) -> (u32, u32, u32) {
    if exponent == 0 {
        return (size, 0, 0);
    }
    let wanted = size.leading_zeros().saturating_sub(u32::BITS - 1 - MANTISSA_BITS);
    if wanted < exponent {
        (size << wanted, exponent - wanted, wanted)
    } else {
        // `wanted` is at most 23, so this is no large shift.
        (size << (exponent - 1), 0, exponent - 1)
    }
}
