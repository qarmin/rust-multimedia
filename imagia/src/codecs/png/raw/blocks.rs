//! An inflate that can begin at any bit of a deflate stream and tells where it stopped, to go on behind damage.

use alloc::rc::Rc;

use crate::prelude::*;

const SYMBOLS: usize = 288;
const DISTANCES: usize = 32;
const END_OF_BLOCK: usize = 256;
const LONGEST_CODE: usize = 15;
const ORDER_OF_LENGTHS: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
/// What the building of the tables of a block costs, next to a byte of its content.
const COST_OF_BLOCK: u64 = 2048;

#[derive(Clone, Copy)]
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    /// At least 56 bits from here on, with zeros behind the end.
    fn peek(&self) -> u64 {
        let start = self.at / 8;
        let value = |bytes: &[u8]| bytes.iter().rev().fold(0, |word, &byte| word << 8 | u64::from(byte));
        let word = if let Some(bytes) = self.data.get(start..).and_then(<[u8]>::first_chunk::<8>) {
            u64::from_le_bytes(*bytes)
        } else {
            value(self.data.get(start..).unwrap_or_default())
        };
        word >> (self.at % 8)
    }

    fn take(&mut self, count: usize) -> Option<usize> {
        let value = self.peek() & ((1 << count) - 1);
        self.at += count;
        (self.at <= self.data.len() * 8).then_some(value as usize)
    }
}

/// The codes of an alphabet: for every value of the next bits the symbol and the length of its code, 0 for none.
struct Codes {
    entries: Vec<u16>,
    bits: usize,
}

impl Codes {
    /// `None` when the lengths do not use up all codes. Only the distances may have no code at all or a single one.
    fn new(lengths: &[u8], may_be_single: bool) -> Option<Self> {
        let mut counts = [0_usize; LONGEST_CODE + 1];
        for &length in lengths {
            counts[usize::from(length)] += 1;
        }
        counts[0] = 0;
        let used: usize = counts.iter().sum();
        let space: usize = (1..=LONGEST_CODE)
            .map(|length| counts[length] << (LONGEST_CODE - length))
            .sum();
        let is_single = may_be_single && (used == 0 || used == 1 && counts[1] == 1);
        if space != 1 << LONGEST_CODE && !is_single {
            return None;
        }
        let bits = counts.iter().rposition(|&count| count > 0).unwrap_or(1);
        let mut next = [0_usize; LONGEST_CODE + 2];
        for length in 1..=LONGEST_CODE {
            next[length + 1] = (next[length] + counts[length]) << 1;
        }
        let mut entries = vec![0; 1 << bits];
        for (symbol, &length) in lengths.iter().enumerate().filter(|(_, length)| **length > 0) {
            let length = usize::from(length);
            let code = next[length];
            next[length] += 1;
            let reversed = code.reverse_bits() >> (usize::BITS as usize - length);
            for entry in entries[reversed..].iter_mut().step_by(1 << length) {
                *entry = (symbol << 4 | length) as u16;
            }
        }
        Some(Self { entries, bits })
    }

    fn read(&self, bits: &mut Bits<'_>) -> Option<usize> {
        let entry = self.entries[bits.peek() as usize & ((1 << self.bits) - 1)];
        let length = usize::from(entry & 15);
        bits.at += length;
        (length > 0 && bits.at <= bits.data.len() * 8).then_some(usize::from(entry >> 4))
    }
}

struct Tables {
    symbols: Codes,
    distances: Codes,
}

/// A block whose codes are known.
#[derive(Clone)]
pub(super) struct Block {
    tables: Rc<Tables>,
    is_last: bool,
}

/// Where decoding can begin: at the head of a block, or at a symbol inside of one.
#[derive(Clone)]
pub(super) struct Start {
    pub(super) bit: usize,
    pub(super) block: Option<Block>,
}

/// Where and why decoding stopped.
pub(super) enum End {
    /// Behind the last block.
    Clean { bit: usize },
    /// Here is something that no encoder writes, or the output refused it.
    Fault(Start),
    /// At the end of the block that was asked for.
    Block { bit: usize },
}

/// What takes the decoded bytes; `false` ends the decoding.
pub(super) trait Output {
    /// Called in front of every symbol.
    fn place(&mut self, _start: usize, _block: &Block) {}
    fn literal(&mut self, byte: u8) -> bool;
    fn copy(&mut self, len: usize, distance: usize) -> bool;
}

/// Only counts the bytes.
pub(super) struct Counter {
    pub(super) bytes: u64,
    pub(super) most: u64,
}

impl Output for Counter {
    fn literal(&mut self, _: u8) -> bool {
        self.copy(1, 1)
    }

    fn copy(&mut self, len: usize, _: usize) -> bool {
        self.bytes += len as u64;
        self.bytes <= self.most
    }
}

enum Content {
    Stored { len: usize, is_last: bool },
    Coded(Block),
}

pub(super) struct Inflate<'a> {
    data: &'a [u8],
    fixed: Option<Rc<Tables>>,
    /// Steps that may still be made, so that a hostile stream cannot be decoded from each of its bits on.
    pub(super) work: u64,
}

impl<'a> Inflate<'a> {
    pub(super) fn new(data: &'a [u8], work: u64) -> Self {
        Self {
            data,
            fixed: None,
            work,
        }
    }

    pub(super) fn is_near_end(&self, bit: usize, bytes: usize) -> bool {
        bit.div_ceil(8) + bytes >= self.data.len()
    }

    fn spend(&mut self, cost: u64) -> Option<()> {
        self.work = self.work.checked_sub(cost)?;
        Some(())
    }

    /// The first bit from `from` on where a block with codes of its own can begin.
    pub(super) fn find_block(&mut self, from: usize) -> Option<usize> {
        const DYNAMIC: u64 = 2;
        const MOST_SYMBOLS: u64 = 286 - 257;
        const MOST_DISTANCES: u64 = 30 - 1;
        let mut bits = Bits {
            data: self.data,
            at: from,
        };
        while bits.at < self.data.len() * 8 {
            self.spend(1)?;
            let head = bits.peek();
            if head >> 1 & 3 == DYNAMIC
                && head >> 3 & 31 <= MOST_SYMBOLS
                && head >> 8 & 31 <= MOST_DISTANCES
                && self.head(&mut bits.clone()).is_some()
            {
                return Some(bits.at);
            }
            bits.at += 1;
        }
        None
    }

    fn head(&mut self, bits: &mut Bits<'_>) -> Option<Content> {
        let is_last = bits.take(1)? == 1;
        let tables = match bits.take(2)? {
            0 => {
                bits.at = bits.at.next_multiple_of(8);
                let len = bits.take(16)?;
                return (bits.take(16)? == len ^ 0xFFFF).then_some(Content::Stored { len, is_last });
            }
            1 => self.fixed()?,
            2 => Rc::new(self.tables(bits)?),
            _ => return None,
        };
        Some(Content::Coded(Block { tables, is_last }))
    }

    fn fixed(&mut self) -> Option<Rc<Tables>> {
        if self.fixed.is_none() {
            let mut lengths = [8; SYMBOLS];
            lengths[144..256].fill(9);
            lengths[256..280].fill(7);
            self.fixed = Some(Rc::new(Tables {
                symbols: Codes::new(&lengths, false)?,
                distances: Codes::new(&[5; DISTANCES], false)?,
            }));
        }
        self.fixed.clone()
    }

    fn tables(&mut self, bits: &mut Bits<'_>) -> Option<Tables> {
        const FIRST_LENGTH_CODES: usize = 4;
        let symbols = bits.take(5)? + 257;
        let distances = bits.take(5)? + 1;
        let count = bits.take(4)? + FIRST_LENGTH_CODES;
        let mut lengths = [0; ORDER_OF_LENGTHS.len()];
        for &at in &ORDER_OF_LENGTHS[..count] {
            lengths[at] = bits.take(3)? as u8;
        }
        let space: usize = lengths
            .iter()
            .filter(|length| **length > 0)
            .map(|length| 128 >> length)
            .sum();
        if space != 128 {
            return None;
        }
        self.spend(COST_OF_BLOCK)?;
        let codes = Codes::new(&lengths, false)?;
        let mut all = [0_u8; SYMBOLS + DISTANCES];
        let mut at = 0;
        while at < symbols + distances {
            let (value, repeat) = match codes.read(bits)? {
                16 => (*all.get(at.checked_sub(1)?)?, 3 + bits.take(2)?),
                17 => (0, 3 + bits.take(3)?),
                18 => (0, 11 + bits.take(7)?),
                length => (length as u8, 1),
            };
            if at + repeat > symbols + distances {
                return None;
            }
            all[at..at + repeat].fill(value);
            at += repeat;
        }
        if all[END_OF_BLOCK] == 0 {
            return None;
        }
        Some(Tables {
            symbols: Codes::new(&all[..symbols], false)?,
            distances: Codes::new(&all[symbols..symbols + distances], true)?,
        })
    }

    /// Decodes from `start` to the end of the stream, or only to that of the first block.
    pub(super) fn run(&mut self, start: Start, one_block: bool, output: &mut impl Output) -> End {
        let mut bits = Bits {
            data: self.data,
            at: start.bit,
        };
        let mut inside = start.block;
        loop {
            let head = bits.at;
            let content = match inside.take() {
                Some(block) => Some(Content::Coded(block)),
                None => self.head(&mut bits),
            };
            let is_last = match content {
                None => return End::Fault(Start { bit: head, block: None }),
                Some(Content::Stored { len, is_last }) => {
                    let from = bits.at / 8;
                    let Some(stored) = crate::slices::part(self.data, from, len) else {
                        return End::Fault(Start { bit: head, block: None });
                    };
                    if self.spend(len as u64 + 1).is_none() || !stored.iter().all(|&byte| output.literal(byte)) {
                        return End::Fault(Start { bit: head, block: None });
                    }
                    bits.at += len * 8;
                    is_last
                }
                Some(Content::Coded(block)) => {
                    if let Err(bit) = self.coded(&mut bits, &block, output) {
                        return End::Fault(Start {
                            bit,
                            block: Some(block),
                        });
                    }
                    block.is_last
                }
            };
            if is_last {
                return End::Clean { bit: bits.at };
            }
            if one_block {
                return End::Block { bit: bits.at };
            }
        }
    }

    /// The symbols of a block up to its end, or the bit of the one that is wrong.
    fn coded(&mut self, bits: &mut Bits<'_>, block: &Block, output: &mut impl Output) -> Result<(), usize> {
        loop {
            let at = bits.at;
            output.place(at, block);
            let symbol = block.tables.symbols.read(bits).ok_or(at)?;
            match symbol {
                END_OF_BLOCK => return Ok(()),
                0..END_OF_BLOCK => {
                    self.spend(1).ok_or(at)?;
                    if !output.literal(symbol as u8) {
                        return Err(at);
                    }
                }
                _ => {
                    let (len, distance) = copied(symbol, &block.tables.distances, bits).ok_or(at)?;
                    self.spend(len as u64).ok_or(at)?;
                    if !output.copy(len, distance) {
                        return Err(at);
                    }
                }
            }
        }
    }
}

/// Length and distance of a copy, whose symbol was read.
fn copied(symbol: usize, distances: &Codes, bits: &mut Bits<'_>) -> Option<(usize, usize)> {
    const FIRST_WITH_EXTRA_BITS: usize = 265;
    const LONGEST: usize = 285;
    const LAST_DISTANCE: usize = 29;
    let len = match symbol {
        ..FIRST_WITH_EXTRA_BITS => symbol - 254,
        FIRST_WITH_EXTRA_BITS..LONGEST => {
            let extra = (symbol - 261) / 4;
            (((symbol - 261) % 4 + 4) << extra) + 3 + bits.take(extra)?
        }
        LONGEST => 258,
        _ => return None,
    };
    let distance = match distances.read(bits)? {
        code @ ..4 => code + 1,
        code @ 4..=LAST_DISTANCE => {
            let extra = code / 2 - 1;
            ((2 + code % 2) << extra) + 1 + bits.take(extra)?
        }
        _ => return None,
    };
    Some((len, distance))
}
