//! The range coder of Monkey's Audio and the numbers that are coded with it.
//!
//! A number is divided by a size that follows the mean of the ones before it. The quotient is one of 64 symbols with fixed chances, the rest has equal ones.
#![expect(clippy::indexing_slicing, reason = "the last border is larger than every part")]

use super::{Fault, Version};

const SYMBOLS: usize = 64;
/// All symbols that are not in the lists of chances have one part of this many.
const PARTS: u32 = 1 << PART_BITS;
const PART_BITS: u32 = 16;
/// Chances of the first symbols. Taken from oxideav-ape, see `LICENSE_THIRD_PARTY`.
const CHANCES: [u16; 18] = [
    19578, 16582, 12257, 7906, 4576, 2366, 1170, 536, 261, 119, 65, 31, 19, 10, 6, 3, 3, 2,
];
/// The same before version 3.99.
const OLD_CHANCES: [u16; 21] = [
    14824, 13400, 11124, 8507, 6139, 4177, 2755, 1756, 1104, 677, 415, 248, 150, 89, 54, 31, 19, 11, 7, 4, 2,
];
/// Numbers behind the end that a healthy frame may still look at.
const MOST_BEHIND: usize = 8;

/// Where the part of every symbol begins, and the end of the last one.
const fn borders(chances: &[u16]) -> [u32; SYMBOLS + 1] {
    let mut borders = [0; SYMBOLS + 1];
    let mut symbol = 0;
    while symbol < SYMBOLS {
        let chance = if symbol < chances.len() {
            chances[symbol] as u32
        } else {
            1
        };
        borders[symbol + 1] = borders[symbol] + chance;
        symbol += 1;
    }
    assert!(borders[SYMBOLS] == PARTS);
    borders
}

static BORDERS: [u32; SYMBOLS + 1] = borders(&CHANCES);
static OLD_BORDERS: [u32; SYMBOLS + 1] = borders(&OLD_CHANCES);

#[derive(Debug)]
struct RangeReader<'a> {
    data: &'a [u8],
    next: usize,
    /// Its lowest bit still belongs to the next byte of `place`.
    last: u8,
    place: u32,
    width: u32,
}

impl<'a> RangeReader<'a> {
    fn new(data: &'a [u8]) -> Result<Self, Fault> {
        const FIRST_BITS: u32 = 7;
        // The first byte means nothing.
        let &[_, first, ..] = data else {
            return Err("a frame of Monkey's Audio has no sound");
        };
        Ok(Self {
            data,
            next: 2,
            last: first,
            place: u32::from(first >> 1),
            width: 1 << FIRST_BITS,
        })
    }

    #[inline(always)]
    fn fill(&mut self) {
        const LEAST: u32 = 1 << 23;
        while self.width <= LEAST {
            let byte = self.data.get(self.next).copied().unwrap_or(0);
            self.next += 1;
            self.place = self.place << 8 | u32::from(self.last << 7 | byte >> 1);
            self.last = byte;
            self.width <<= 8;
        }
    }

    /// One of `count` numbers with the same chance. More is only returned when the frame is damaged.
    #[inline(always)]
    fn equal(&mut self, count: u32) -> u32 {
        self.fill();
        self.width /= count;
        let number = self.place / self.width;
        self.place %= self.width;
        number
    }

    #[inline(always)]
    fn bits(&mut self, count: u32) -> u32 {
        self.fill();
        self.width >>= count;
        let number = self.place / self.width;
        self.place %= self.width;
        number
    }

    #[inline(always)]
    fn symbol(&mut self, borders: &[u32; SYMBOLS + 1]) -> Result<u32, Fault> {
        self.fill();
        self.width >>= PART_BITS;
        let part = self.place / self.width;
        if part >= PARTS {
            return Err("a frame of Monkey's Audio has a number that is too large");
        }
        let mut symbol = 0;
        while borders[symbol + 1] <= part {
            symbol += 1;
        }
        self.place -= self.width * borders[symbol];
        self.width *= borders[symbol + 1] - borders[symbol];
        Ok(symbol as u32)
    }
}

/// How large the numbers of a channel are.
#[derive(Debug, Clone, Copy)]
pub(super) struct Size {
    /// 32 times their mean, halved.
    sum: u32,
    /// Bits of the rest, only used before version 3.99.
    bits: u32,
}

impl Default for Size {
    fn default() -> Self {
        Self {
            sum: Self::least_sum(Self::FIRST_BITS),
            bits: Self::FIRST_BITS,
        }
    }
}

impl Size {
    const FIRST_BITS: u32 = 10;
    const MOST_BITS: u32 = 27;
    const SLOWNESS: u32 = 5;

    /// From which sum on the rest has a number of bits.
    const fn least_sum(bits: u32) -> u32 {
        if bits == 0 { 0 } else { 1 << (bits + Self::SLOWNESS - 1) }
    }

    #[inline(always)]
    const fn follow(&mut self, number: u64) {
        let half = number.div_ceil(2) as u32;
        let mean = self.sum.wrapping_add(1 << (Self::SLOWNESS - 1)) >> Self::SLOWNESS;
        self.sum = self.sum.wrapping_add(half).wrapping_sub(mean);
        if self.sum < Self::least_sum(self.bits) {
            self.bits -= 1;
        } else if self.bits < Self::MOST_BITS && self.sum >= Self::least_sum(self.bits + 1) {
            self.bits += 1;
        }
    }
}

/// The coded numbers of a frame.
#[derive(Debug)]
pub(super) struct Numbers<'a> {
    reader: RangeReader<'a>,
    is_old: bool,
}

impl<'a> Numbers<'a> {
    pub(super) fn new(data: &'a [u8], version: Version) -> Result<Self, Fault> {
        Ok(Self {
            reader: RangeReader::new(data)?,
            is_old: version < Version::NEW_NUMBERS,
        })
    }

    #[cfg(feature = "repair")]
    pub(super) const fn used_bytes(&self) -> usize {
        self.reader.next
    }

    /// Whether more was read than there is.
    pub(super) const fn is_behind_end(&self) -> bool {
        self.reader.next > self.reader.data.len() + MOST_BEHIND
    }

    #[inline(always)]
    pub(super) fn next(&mut self, size: &mut Size) -> Result<i64, Fault> {
        let number = if self.is_old {
            self.old_number(size.bits)?
        } else {
            self.number(size.sum)?
        };
        size.follow(number);
        let half = (number >> 1).cast_signed();
        Ok(if number & 1 == 1 { half + 1 } else { -half })
    }

    #[inline(always)]
    fn number(&mut self, sum: u32) -> Result<u64, Fault> {
        /// In the place of a number, followed by the real one, which is divided by `LARGE`.
        const IS_LARGE: u32 = 1;
        const LARGE: u32 = 1 << 15;
        let mut divisor = (sum >> Size::SLOWNESS).max(1);
        let mut quotient = self.reader.symbol(&BORDERS)?;
        while quotient as usize == SYMBOLS - 1 {
            quotient = self.reader.bits(PART_BITS) << PART_BITS | self.reader.bits(PART_BITS);
            if quotient != IS_LARGE {
                break;
            }
            if self.is_behind_end() {
                return Err(ENDS);
            }
            divisor = LARGE;
            quotient = self.reader.symbol(&BORDERS)?;
        }
        let rest = if divisor < PARTS {
            self.reader.equal(divisor)
        } else {
            let shift = u32::BITS - divisor.leading_zeros() - PART_BITS;
            let high = self.reader.equal((divisor >> shift) + 1);
            let low = self.reader.bits(shift);
            (high << shift).wrapping_add(low)
        };
        Ok(u64::from(rest) + u64::from(quotient) * u64::from(divisor))
    }

    fn old_number(&mut self, bits: u32) -> Result<u64, Fault> {
        const COUNT_BITS: u32 = 5;
        let symbol = self.reader.symbol(&OLD_BORDERS)?;
        let (quotient, bits) = if symbol as usize == SYMBOLS - 1 {
            (0, self.reader.bits(COUNT_BITS))
        } else {
            (symbol, bits.saturating_sub(1))
        };
        let low = self.reader.bits(bits.min(PART_BITS));
        let high = if bits > PART_BITS {
            self.reader.bits(bits - PART_BITS)
        } else {
            0
        };
        Ok((u64::from(low) | u64::from(high) << PART_BITS) + (u64::from(quotient) << bits))
    }
}

pub(super) const ENDS: Fault = "a frame of Monkey's Audio ends too early";
