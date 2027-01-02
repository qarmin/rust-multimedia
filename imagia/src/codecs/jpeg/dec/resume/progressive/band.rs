//! The first scan of a band of AC coefficients, read past its faults.

use super::{
    super::{
        super::{Huffman, NATURAL_ORDER},
        MAX_AC, MOST_PROBED_BLOCKS, Scan, extra, symbol,
    },
    BITS_OF_PADDING,
};
use crate::prelude::*;

/// Blocks that have to follow each other without a fault for a place to count as readable again.
const PROBE_BLOCKS: usize = 24;

/// The coefficients of consecutive blocks, those that are not zero by their place in the zigzag.
#[derive(Default)]
pub(super) struct Blocks {
    values: Vec<(u8, i16)>,
    /// Where the values of every block end.
    ends: Vec<u32>,
    pub faults: usize,
}

impl Blocks {
    pub(super) fn len(&self) -> usize {
        self.ends.len()
    }

    pub(super) fn of(&self, n: usize) -> &[(u8, i16)] {
        let from = n.checked_sub(1).map_or(0, |before| self.ends[before] as usize);
        &self.values[from..self.ends[n] as usize]
    }

    fn end_block(&mut self, times: usize) {
        self.ends.extend(core::iter::repeat_n(self.values.len() as u32, times));
    }
}

pub(super) struct Band<'a> {
    pub scan: &'a Scan,
    pub table: &'a Huffman,
    pub quant: [u16; 64],
    pub from: usize,
    pub to: usize,
    pub low_bit: u32,
}

impl Band<'_> {
    /// Reads the block at the bit `at`: the bit behind it and how many empty blocks follow, `None` for what no encoder writes.
    fn block(&self, mut at: usize, values: &mut Vec<(u8, i16)>) -> Option<(usize, usize)> {
        let mut k = self.from;
        while k <= self.to {
            let window = self.scan.window(at);
            let (code, len) = symbol(self.table, window)?;
            let (run, size) = (usize::from(code >> 4), u32::from(code & 15));
            at += (len + size) as usize;
            if size == 0 {
                if run == 15 {
                    k += 16;
                    continue;
                }
                let more = (window << len >> 1 >> (63 - run)) as usize;
                return Some((at + run, (1 << run) - 1 + more));
            }
            k += run;
            if k > self.to {
                return None;
            }
            let value = extra(window, len, size) << self.low_bit;
            let step = i32::from(self.quant[NATURAL_ORDER[k]]);
            if value.abs().saturating_mul(step) > MAX_AC + (step << self.low_bit) {
                return None;
            }
            values.push((k as u8, value as i16));
            k += 1;
        }
        (k == self.to + 1).then_some((at, 0))
    }

    /// All blocks, those on both sides of a fault next to each other, at most `most`.
    pub(super) fn blocks(&self, most: usize) -> Blocks {
        let end = self.scan.bytes.len() * 8;
        let mut blocks = Blocks::default();
        let (mut at, mut probed) = (0, 0);
        while at + BITS_OF_PADDING < end && blocks.len() < most {
            let before = blocks.values.len();
            if let Some((next, empty)) = self.block(at, &mut blocks.values).filter(|&(next, _)| next <= end) {
                blocks.end_block(1);
                blocks.end_block(empty.min(most - blocks.len()));
                at = next;
            } else {
                blocks.values.truncate(before);
                blocks.faults += 1;
                at = (at + 1..end)
                    .find(|&bit| probed > MOST_PROBED_BLOCKS || self.is_readable(bit, end, &mut probed))
                    .unwrap_or(end);
            }
        }
        blocks
    }

    fn is_readable(&self, mut at: usize, end: usize, probed: &mut usize) -> bool {
        let mut values = Vec::new();
        for _ in 0..PROBE_BLOCKS {
            *probed += 1;
            values.clear();
            match self.block(at, &mut values) {
                Some((next, _)) if next <= end => at = next,
                _ => return false,
            }
            if at + BITS_OF_PADDING >= end {
                break;
            }
        }
        true
    }
}
