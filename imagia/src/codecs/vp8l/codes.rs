//! The bit reader of VP8L and its prefix codes as lookup tables.

use super::corrupt;
use crate::{Result, prelude::*};

/// Bytes that three refills take, with the 8 that the last one looks at.
const MARGIN: usize = 32;

#[derive(Clone)]
pub(super) struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    pub(super) acc: u64,
    pub(super) count: u32,
    overrun: bool,
}

impl<'a> Bits<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            acc: 0,
            count: 0,
            overrun: false,
        }
    }

    /// Makes at least 56 bits available, or returns `false` near the end of the data.
    #[inline(always)]
    pub(super) fn refill(&mut self) -> bool {
        let Some(word) = self.data.get(self.pos..).and_then(|rest| rest.first_chunk::<8>()) else {
            return false;
        };
        self.acc |= u64::from_le_bytes(*word) << self.count;
        let taken = (63 - self.count) >> 3;
        self.pos += taken as usize;
        self.count += taken * 8;
        true
    }

    /// The largest symbol with everything that belongs to it can be read without looking for the end of the data.
    #[inline(always)]
    pub(super) fn has_margin(&self) -> bool {
        self.pos + MARGIN <= self.data.len()
    }

    #[inline(always)]
    pub(super) fn fill(&mut self) {
        if self.refill() {
            return;
        }
        while self.count <= 56 {
            let Some(&b) = self.data.get(self.pos) else { break };
            self.acc |= u64::from(b) << self.count;
            self.count += 8;
            self.pos += 1;
        }
    }

    #[inline(always)]
    fn peek(&mut self, n: u32) -> u32 {
        self.fill();
        (self.acc & ((1u64 << n) - 1)) as u32
    }

    #[inline(always)]
    fn skip(&mut self, n: u32) {
        if n > self.count {
            self.overrun = true;
            self.acc = 0;
            self.count = 0;
        } else {
            self.skip_available(n);
        }
    }

    /// For bits that are known to be there.
    #[inline(always)]
    pub(super) fn skip_available(&mut self, n: u32) {
        self.acc >>= n;
        self.count -= n;
    }

    pub(super) fn read(&mut self, n: u32) -> u32 {
        let v = self.peek(n);
        self.skip(n);
        v
    }

    /// Whole bytes that no value was read from.
    pub(super) fn unused_bytes(&self) -> usize {
        self.data.len() - self.pos + self.count as usize / 8
    }

    pub(super) fn check(&self) -> Result<()> {
        if self.overrun {
            Err(corrupt("truncated data").with_kind(crate::ErrorKind::Truncated))
        } else {
            Ok(())
        }
    }
}

/// Symbols of the first code that are the green of a pixel.
pub(super) const LITERALS: u16 = 256;
/// Symbols of the first code between the literals and the colour cache.
pub(super) const LENGTH_PREFIXES: u16 = 24;
pub(super) const FIRST_CACHED: u16 = LITERALS + LENGTH_PREFIXES;

const ROOT_BITS: u32 = 8;
const MAX_CODE_LENGTH: usize = 15;

/// A symbol and the length of its code, or for the first bits of longer codes where the table of the rest begins and how many bits that takes.
#[derive(Clone, Copy, Default)]
struct Entry {
    value: u16,
    length: u8,
    more_bits: u8,
}

/// A prefix code; one with a single symbol takes no bits.
pub(super) struct Code {
    table: Vec<Entry>,
}

impl Code {
    pub(super) fn new(lengths: &[u8]) -> Result<Self> {
        let mut counts = [0u16; MAX_CODE_LENGTH + 1];
        for &length in lengths {
            counts[usize::from(length)] += 1;
        }
        let used = lengths.len() - usize::from(counts[0]);
        if used == 0 {
            return Err(corrupt("empty prefix code"));
        }
        if used == 1 {
            let symbol = lengths.iter().position(|&length| length != 0).unwrap_or(0);
            let entry = Entry {
                value: symbol as u16,
                ..Entry::default()
            };
            return Ok(Self {
                table: vec![entry; 1 << ROOT_BITS],
            });
        }
        let mut left = 1i32;
        for &c in &counts[1..] {
            left = (left << 1) - i32::from(c);
            if left < 0 {
                return Err(corrupt("oversubscribed prefix code"));
            }
        }
        if left != 0 {
            return Err(corrupt("incomplete prefix code"));
        }
        let mut next = [0u16; MAX_CODE_LENGTH + 2];
        for length in 1..=MAX_CODE_LENGTH {
            next[length + 1] = next[length] + counts[length];
        }
        let mut symbols = vec![0u16; used];
        for (symbol, &length) in lengths.iter().enumerate() {
            if length != 0 {
                let at = &mut next[usize::from(length)];
                symbols[usize::from(*at)] = symbol as u16;
                *at += 1;
            }
        }
        Ok(Self {
            table: lookup_table(&counts, &symbols),
        })
    }

    #[inline(always)]
    pub(super) fn read(&self, bits: &mut Bits) -> u16 {
        bits.fill();
        self.read_filled(bits)
    }

    #[inline(always)]
    fn entry(&self, acc: u64) -> Entry {
        let entry = self.table[(acc & ((1 << ROOT_BITS) - 1)) as usize];
        if entry.more_bits == 0 {
            return entry;
        }
        let index = acc >> ROOT_BITS & ((1 << entry.more_bits) - 1);
        self.table[usize::from(entry.value) + index as usize]
    }

    #[inline(always)]
    pub(super) fn read_filled(&self, bits: &mut Bits) -> u16 {
        let entry = self.entry(bits.acc);
        bits.skip(u32::from(entry.length));
        entry.value
    }

    /// [`Self::read_filled`] when the longest code is known to be there.
    #[inline(always)]
    pub(super) fn read_available(&self, bits: &mut Bits) -> u16 {
        let entry = self.entry(bits.acc);
        bits.skip_available(u32::from(entry.length));
        entry.value
    }
}

/// For a complete code with `counts` codes of each length and its symbols in the order of their codes.
fn lookup_table(counts: &[u16; MAX_CODE_LENGTH + 1], symbols: &[u16]) -> Vec<Entry> {
    let mut table = vec![Entry::default(); 1 << ROOT_BITS];
    let mut code = 0u32;
    let mut symbols = symbols.iter();
    // where the codes that start like the current one go on, for how many bits, and that start
    let mut rest = (0, 0, None);
    for length in 1..=MAX_CODE_LENGTH as u32 {
        for _ in 0..counts[length as usize] {
            let Some(&value) = symbols.next() else { return table };
            let reversed = code.reverse_bits() >> (u32::BITS - length);
            let entry = Entry {
                value,
                length: length as u8,
                more_bits: 0,
            };
            if length <= ROOT_BITS {
                for slot in table[reversed as usize..].iter_mut().step_by(1 << length) {
                    *slot = entry;
                }
            } else {
                let start = code >> (length - ROOT_BITS);
                if rest.2 != Some(start) {
                    let more_bits = longest_with_start(code, length, counts) - ROOT_BITS;
                    rest = (table.len(), more_bits, Some(start));
                    table[(reversed & ((1 << ROOT_BITS) - 1)) as usize] = Entry {
                        value: table.len() as u16,
                        length: 0,
                        more_bits: more_bits as u8,
                    };
                    table.resize(table.len() + (1 << more_bits), Entry::default());
                }
                let first = rest.0 + (reversed >> ROOT_BITS) as usize;
                for slot in table[first..].iter_mut().step_by(1 << (length - ROOT_BITS)) {
                    *slot = entry;
                }
            }
            code += 1;
        }
        code <<= 1;
    }
    table
}

/// The length of the longest code with the first [`ROOT_BITS`] of `code`, which is the first one of `length` bits with them.
fn longest_with_start(code: u32, mut length: u32, counts: &[u16; MAX_CODE_LENGTH + 1]) -> u32 {
    // codes of this length that come before `code`
    let mut first = 0u32;
    for shorter in &counts[1..length as usize] {
        first = (first + u32::from(*shorter)) << 1;
    }
    let mut room = 1u32 << (length - ROOT_BITS);
    let mut available = first + u32::from(counts[length as usize]) - code;
    while available < room && (length as usize) < MAX_CODE_LENGTH {
        room = (room - available) << 1;
        length += 1;
        available = u32::from(counts[length as usize]);
    }
    length
}

/// Bits that are looked up at once in [`PixelTable`].
const PIXEL_BITS: u32 = 10;
/// With fewer pixels in a group its table costs more than it saves.
const MIN_TABLE_PIXELS: usize = 2048;

/// What the next [`PIXEL_BITS`] stand for: a whole pixel, a colour of the cache, or just the symbol of the first code when its bits are all among them. The length of the code
/// is in the lowest byte, 0 when it is unknown.
#[derive(Clone, Copy)]
pub(super) struct Packed(u64);

impl Packed {
    const IS_COLOR: u64 = 1 << 8;
    const IS_CACHED: u64 = 1 << 9;
    const VALUE_SHIFT: u32 = 32;

    const fn new(value: u32, length: u32, flags: u64) -> Self {
        Self((value as u64) << Self::VALUE_SHIFT | length as u64 | flags)
    }

    #[inline(always)]
    pub(super) const fn length(self) -> u32 {
        self.0 as u8 as u32
    }

    #[inline(always)]
    pub(super) const fn value(self) -> u32 {
        (self.0 >> Self::VALUE_SHIFT) as u32
    }

    #[inline(always)]
    pub(super) const fn is_color(self) -> bool {
        self.0 & Self::IS_COLOR != 0
    }

    /// The value is the index of a colour in the cache.
    #[inline(always)]
    pub(super) const fn is_cached(self) -> bool {
        self.0 & Self::IS_CACHED != 0
    }
}

/// The five codes of a part of the picture.
pub(super) struct Group {
    pub(super) green: Code,
    pub(super) red: Code,
    pub(super) blue: Code,
    pub(super) alpha: Code,
    pub(super) distance: Code,
    /// Pixels whose four codes are short, which are most of them, by the bits of all codes together.
    pixels: Option<Box<[Packed; 1 << PIXEL_BITS]>>,
}

impl Group {
    /// `count` is the number of pixels that the group is for.
    pub(super) fn new([green, red, blue, alpha, distance]: [Code; 5], count: usize) -> Self {
        let mut group = Self {
            green,
            red,
            blue,
            alpha,
            distance,
            pixels: None,
        };
        if count >= MIN_TABLE_PIXELS {
            group.pixels = Some(Box::new(core::array::from_fn(|bits| group.packed(bits as u64))));
        }
        group
    }

    fn packed(&self, bits: u64) -> Packed {
        let green = self.green.entry(bits);
        let first = u32::from(green.length);
        if first > PIXEL_BITS {
            return Packed::new(0, 0, 0);
        }
        if let Some(index) = green.value.checked_sub(FIRST_CACHED) {
            return Packed::new(u32::from(index), first, Packed::IS_COLOR | Packed::IS_CACHED);
        }
        let only_first = Packed::new(u32::from(green.value), first, 0);
        if green.value >= LITERALS {
            return only_first;
        }
        let mut length = first;
        let mut argb = u32::from(green.value) << 8;
        for (code, shift) in [(&self.red, 16), (&self.blue, 0), (&self.alpha, 24)] {
            // zeros follow the known bits; a code that needs them makes the length too large
            let entry = code.entry(bits >> length);
            length += u32::from(entry.length);
            argb |= u32::from(entry.value) << shift;
        }
        if length > PIXEL_BITS {
            only_first
        } else {
            Packed::new(argb, length, Packed::IS_COLOR)
        }
    }

    #[inline(always)]
    pub(super) fn pixel_table(&self) -> Option<&[Packed; 1 << PIXEL_BITS]> {
        self.pixels.as_deref()
    }
}

#[inline(always)]
pub(super) fn peek_pixel(table: &[Packed; 1 << PIXEL_BITS], acc: u64) -> Packed {
    table[(acc & ((1 << PIXEL_BITS) - 1)) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lengths of a complete code that begins with a few short codes.
    fn lengths(seed: u32, longest: u8) -> Vec<u8> {
        let mut state = seed;
        let mut lengths = vec![1u8, 1];
        while lengths.len() < 250 {
            state = state.wrapping_mul(0x915F_77F5).wrapping_add(1);
            let at = (state >> 16) as usize % lengths.len();
            if lengths[at] < longest {
                lengths[at] += 1;
                lengths.push(lengths[at]);
            } else if lengths.iter().all(|&length| length == longest) {
                break;
            }
        }
        lengths
    }

    /// The symbol and the length of the code that `bits` begin with, found bit by bit.
    fn read_slowly(lengths: &[u8], bits: u64) -> (u16, u8) {
        let (mut code, mut first) = (0u32, 0u32);
        for length in 1..=MAX_CODE_LENGTH as u8 {
            code = code << 1 | (bits >> (length - 1) & 1) as u32;
            let mut symbols = (0u16..).zip(lengths).filter(|&(_, &other)| other == length);
            let count = symbols.clone().count() as u32;
            if code < first + count {
                let Some((symbol, _)) = symbols.nth((code - first) as usize) else {
                    break;
                };
                return (symbol, length);
            }
            first = (first + count) << 1;
        }
        (0, 0)
    }

    #[test]
    fn tables_give_the_symbols_of_the_codes() -> Result<()> {
        for (seed, longest) in (1..13).zip([4, 7, 8, 9, 10, 11, 12, 13, 14, 15, 15, 15]) {
            let lengths = lengths(seed, longest);
            let code = Code::new(&lengths)?;
            for bits in 0..1 << MAX_CODE_LENGTH {
                let entry = code.entry(bits);
                assert_eq!(
                    (entry.value, entry.length),
                    read_slowly(&lengths, bits),
                    "seed {seed}, bits {bits:b}"
                );
            }
        }
        Ok(())
    }
}
