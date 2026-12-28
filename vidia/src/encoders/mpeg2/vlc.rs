//! The variable length codes of the standard, looked up by what they stand for.

use crate::encoders::{
    common::blocks::{BitWriter, Event, LevelCoding},
    mpeg2::{
        quant::{dequantize_inter, dequantize_intra, quantize_inter, quantize_intra},
        tables::{self, Code},
    },
};

const RUNS: usize = 32;
const LEVELS: usize = 41;
const ESCAPE: (u32, u32) = (0b000_001, 6);
const RUN_BITS: u32 = 6;
const LEVEL_BITS: u32 = 12;
const LEVEL_MASK: u32 = (1 << LEVEL_BITS) - 1;
/// Ends of blocks with the first and with the second table.
const END_OF_BLOCK: (u32, u32) = (0b10, 2);
const SECOND_END_OF_BLOCK: (u32, u32) = (0b0110, 4);
/// A level of one at the start of an inter block has the short code `1s`.
const SHORT_FIRST: (u32, u32) = (0b1, 1);

/// The codes of one table.
pub struct Coefficients {
    codes: Vec<Option<(u16, u8)>>,
    end: (u32, u32),
}

impl Coefficients {
    fn new(table: &[Code<(u8, u8)>], end: (u32, u32)) -> Self {
        let mut codes = vec![None; RUNS * LEVELS];
        for &(bits, length, (run, level)) in table {
            codes[usize::from(run) * LEVELS + usize::from(level)] = Some((bits, length));
        }
        Self { codes, end }
    }

    /// The table for all blocks.
    pub fn first() -> Self {
        Self::new(&tables::COEFFICIENTS, END_OF_BLOCK)
    }

    /// The other one for intra blocks.
    pub fn second() -> Self {
        Self::new(&tables::INTRA_COEFFICIENTS, SECOND_END_OF_BLOCK)
    }

    fn code(&self, run: usize, level: usize) -> Option<(u16, u8)> {
        if run >= RUNS || level >= LEVELS {
            return None;
        }
        self.codes[run * LEVELS + level]
    }

    /// The events of a block from the scan position `start`, then the end of the block.
    pub fn write_block(&self, out: &mut BitWriter, levels: &[i32; 64], start: usize) {
        let mut previous = start;
        for index in start..64 {
            let level = levels[usize::from(tables::ZIGZAG[index])];
            if level == 0 {
                continue;
            }
            let run = index - previous;
            let is_first_of_inter = index == start && start == 0;
            let (value, length) = self.event(run, level, is_first_of_inter);
            out.put(value, length);
            previous = index + 1;
        }
        out.put(self.end.0, self.end.1);
    }

    /// Value and length of the code of a level.
    fn event(&self, run: usize, level: i32, is_first_of_inter: bool) -> (u32, u32) {
        let magnitude = level.unsigned_abs() as usize;
        let sign = u32::from(level < 0);
        if is_first_of_inter && run == 0 && magnitude == 1 {
            (SHORT_FIRST.0 << 1 | sign, SHORT_FIRST.1 + 1)
        } else if let Some((bits, length)) = self.code(run, magnitude) {
            (u32::from(bits) << 1 | sign, u32::from(length) + 1)
        } else {
            let value = (ESCAPE.0 << RUN_BITS | run as u32) << LEVEL_BITS | (level as u32 & LEVEL_MASK);
            (value, ESCAPE.1 + RUN_BITS + LEVEL_BITS)
        }
    }
}

/// The levels of a block in codes of the standard, from the scan position `start` on, which is 0 for inter blocks.
pub struct Levels<'a> {
    pub book: &'a Coefficients,
    pub code: i32,
    pub start: usize,
}

impl LevelCoding for Levels<'_> {
    fn start(&self) -> usize {
        self.start
    }

    fn scan(&self) -> &[u8; 64] {
        &tables::ZIGZAG
    }

    fn nearest(&self, coefficient: i32) -> i32 {
        if self.start == 0 {
            quantize_inter(coefficient, self.code)
        } else {
            quantize_intra(coefficient, self.code)
        }
    }

    fn rebuilt(&self, level: i32) -> i32 {
        if self.start == 0 {
            dequantize_inter(level, self.code)
        } else {
            dequantize_intra(level, self.code)
        }
    }

    fn bits(&self, event: Event) -> u32 {
        let is_inter = self.start == 0;
        // an intra block has its end in any case
        let end = if event.is_last && is_inter { self.book.end.1 } else { 0 };
        self.book.event(event.run, event.level, is_inter && event.index == 0).1 + end
    }
}

pub fn put_code<T: PartialEq + Copy>(out: &mut BitWriter, table: &[Code<T>], value: T) {
    if let Some(&(bits, length, _)) = table.iter().find(|entry| entry.2 == value) {
        out.put(u32::from(bits), u32::from(length));
    }
}
