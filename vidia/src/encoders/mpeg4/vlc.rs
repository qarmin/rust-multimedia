//! The variable length codes of the standard, looked up by what they stand for.

use crate::encoders::{
    common::blocks::{BitWriter, Block, Event, LevelCoding},
    mpeg4::{
        quant::{dequantize, quantize},
        tables::{self, Code},
    },
};

const MAX_LEVEL: usize = 64;
const RUNS: usize = 64;
const ESCAPE: (u32, u32) = (0b11, 7);
const LEVEL_ESCAPE_FLAG: (u32, u32) = (0b0, 1);
const RUN_ESCAPE_FLAGS: (u32, u32) = (0b10, 2);
const FIXED_ESCAPE_FLAGS: (u32, u32) = (0b11, 2);
const RUN_BITS: u32 = 6;
const FIXED_LEVEL_BITS: u32 = 12;
const FIXED_LEVEL_MASK: u32 = (1 << FIXED_LEVEL_BITS) - 1;

pub struct Coefficients {
    /// Lengths of the codes of events, by the slots of `codes`.
    lengths: Vec<u8>,
    codes: Vec<Option<(u16, u8)>>,
    largest_level: [[u8; RUNS]; 2],
    longest_run: [[u8; MAX_LEVEL]; 2],
}

fn slot(last: bool, run: usize, level: usize) -> usize {
    (usize::from(last) * RUNS + run) * MAX_LEVEL + level
}

impl Coefficients {
    pub fn new(table: &[Code<(u8, u8, u8)>]) -> Self {
        let mut codes = vec![None; 2 * RUNS * MAX_LEVEL];
        let mut largest_level = [[0; RUNS]; 2];
        let mut longest_run = [[0; MAX_LEVEL]; 2];
        for &(bits, length, (last, run, level)) in table {
            codes[slot(last != 0, usize::from(run), usize::from(level))] = Some((bits, length));
            let largest = &mut largest_level[usize::from(last)][usize::from(run)];
            *largest = (*largest).max(level);
            let longest = &mut longest_run[usize::from(last)][usize::from(level)];
            *longest = (*longest).max(run);
        }
        let mut book = Self {
            lengths: Vec::new(),
            codes,
            largest_level,
            longest_run,
        };
        book.lengths = (0..2 * RUNS * MAX_LEVEL)
            .map(|slot| {
                let event = Event {
                    index: 0,
                    run: slot / MAX_LEVEL % RUNS,
                    level: (slot % MAX_LEVEL) as i32,
                    is_last: slot >= RUNS * MAX_LEVEL,
                };
                book.event(event).1 as u8
            })
            .collect();
        book
    }

    fn code(&self, last: bool, run: usize, level: usize) -> Option<(u16, u8)> {
        if run >= RUNS || level >= MAX_LEVEL {
            return None;
        }
        self.codes[slot(last, run, level)]
    }

    pub fn write(&self, out: &mut BitWriter, event: Event) {
        let (value, length) = self.event(event);
        out.put(value, length);
    }

    /// Value and length of the code of an event.
    fn event(&self, event: Event) -> (u32, u32) {
        let Event {
            is_last, run, level, ..
        } = event;
        let magnitude = level.unsigned_abs() as usize;
        let sign = u32::from(level < 0);
        let signed = |(bits, length): (u16, u8)| (u32::from(bits) << 1 | sign, u32::from(length) + 1);
        let escaped = |flags: (u32, u32), (bits, length): (u32, u32)| {
            (
                (ESCAPE.0 << flags.1 | flags.0) << length | bits,
                ESCAPE.1 + flags.1 + length,
            )
        };
        if let Some(code) = self.code(is_last, run, magnitude) {
            return signed(code);
        }
        let largest = usize::from(self.largest_level[usize::from(is_last)][run.min(RUNS - 1)]);
        if largest > 0
            && magnitude > largest
            && let Some(code) = self.code(is_last, run, magnitude - largest)
        {
            return escaped(LEVEL_ESCAPE_FLAG, signed(code));
        }
        let longest = usize::from(self.longest_run[usize::from(is_last)][magnitude.min(MAX_LEVEL - 1)]);
        if magnitude < MAX_LEVEL
            && run > longest
            && let Some(code) = self.code(is_last, run - longest - 1, magnitude)
        {
            return escaped(RUN_ESCAPE_FLAGS, signed(code));
        }
        // last, run, a marker, level, a marker
        let run = (u32::from(is_last) << RUN_BITS | run as u32) << 1 | 1;
        let value = (run << FIXED_LEVEL_BITS | (level as u32 & FIXED_LEVEL_MASK)) << 1 | 1;
        escaped(FIXED_ESCAPE_FLAGS, (value, 1 + RUN_BITS + 1 + FIXED_LEVEL_BITS + 1))
    }
}

/// The levels of a block in codes of the standard, from the scan position `start` on.
pub struct Levels<'a> {
    pub book: &'a Coefficients,
    pub quantizer: i32,
    pub start: usize,
    pub scan: &'a [u8; 64],
    /// Levels that a decoder adds to those that are written.
    pub expected: &'a Block,
}

/// Nothing is added to the levels.
pub const NOTHING: Block = [0; 64];

impl LevelCoding for Levels<'_> {
    fn start(&self) -> usize {
        self.start
    }

    fn scan(&self) -> &[u8; 64] {
        self.scan
    }

    fn nearest(&self, coefficient: i32) -> i32 {
        quantize(coefficient, self.quantizer)
    }

    fn rebuilt(&self, level: i32) -> i32 {
        dequantize(level, self.quantizer)
    }

    fn expected(&self, place: usize) -> i32 {
        self.expected[place]
    }

    fn bits(&self, event: Event) -> u32 {
        let magnitude = event.level.unsigned_abs() as usize;
        self.book.lengths[slot(event.is_last, event.run, magnitude.min(MAX_LEVEL - 1))].into()
    }
}

pub struct Codebooks {
    pub intra: Coefficients,
    pub inter: Coefficients,
}

impl Codebooks {
    pub fn new() -> Self {
        Self {
            intra: Coefficients::new(&tables::INTRA_COEFFICIENTS),
            inter: Coefficients::new(&tables::INTER_COEFFICIENTS),
        }
    }
}

pub fn put_code<T: PartialEq + Copy>(out: &mut BitWriter, table: &[Code<T>], value: T) {
    if let Some(&(bits, length, _)) = table.iter().find(|entry| entry.2 == value) {
        out.put(u32::from(bits), u32::from(length));
    }
}
