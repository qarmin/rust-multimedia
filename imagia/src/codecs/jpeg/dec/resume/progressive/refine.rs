//! Scans that refine AC coefficients. How many bits a block takes depends on what is known about it, so behind damage everything is read wrong, without a fault. How the new coefficients of a block go with the old ones tells where that begins, and at which bit and block the scan can be read again.

use core::{cell::Cell, ops::Range};

use super::{
    super::{
        super::{Huffman, band_mask},
        Scan, symbol,
    },
    BITS_OF_PADDING, Plane,
    evidence::{BIT, Evidence, LEARNED, LEVELS, detail_of},
    places::Grid,
};
use crate::prelude::*;

/// So much evidence against the blocks at the end tells of damage, which content that is out of the ordinary does not reach.
const CLEAR: i64 = 60 * BIT as i64;
/// Blocks that are read to judge a place: a first look at all of them, a second one at those that may be right.
const FIRST_LOOK: usize = 24;
const SECOND_LOOK: usize = 400;
/// Evidence that so few blocks can give against the right place.
const NOT_CLEAR: i64 = 8 * BIT as i64;
/// Bits behind the damage of which one is the start of a block, as blocks of the usual length and at least.
const STARTS: (usize, usize) = (4, 96);
/// Blocks that are read to find the places where scans go on, in one file: a second or two.
const MOST_READ: usize = 25_000_000;
/// Places that are read up to the end of the scan.
const FINALISTS: usize = 400;

pub(super) struct Refinement<'a> {
    pub scan: &'a Scan,
    pub table: &'a Huffman,
    pub grid: &'a Grid,
    pub from: usize,
    pub to: usize,
    pub low_bit: u32,
    /// Blocks read while places are tried.
    pub tried: &'a Cell<usize>,
}

/// Where a block begins: its bit and how many blocks, with this one, have nothing new.
#[derive(Clone, Copy, Default, Debug)]
struct State {
    at: usize,
    empty: usize,
}

struct Touched<'a> {
    block: &'a mut [i16; 64],
    nonzero: &'a mut u64,
}

impl Refinement<'_> {
    fn bits(&self, at: usize, count: usize) -> usize {
        if count == 0 {
            return 0;
        }
        (self.scan.window(at) >> (64 - count)) as usize
    }

    /// Corrects the coefficients of `mask` and gives the bit behind them.
    fn correct(&self, at: usize, mut mask: u64, touched: Option<&mut Touched<'_>>) -> usize {
        let Some(touched) = touched else {
            return at + mask.count_ones() as usize;
        };
        let mut at = at;
        while mask != 0 {
            let value = &mut touched.block[mask.trailing_zeros() as usize & 63];
            let step = (1_i16 << self.low_bit) * value.signum();
            if self.bits(at, 1) != 0 {
                *value = value.saturating_add(step);
            }
            at += 1;
            mask &= mask - 1;
        }
        at
    }

    /// Reads one block of which the coefficients `known` are not zero: how many it gets, `None` for what no encoder writes.
    #[inline]
    fn block(&self, state: &mut State, known: u64, mut touched: Option<Touched<'_>>) -> Option<u8> {
        let mut k = self.from;
        let mut added = 0;
        if state.empty == 0 {
            while k <= self.to {
                let (code, len) = symbol(self.table, self.scan.window(state.at))?;
                state.at += len as usize;
                let (run, size) = (usize::from(code >> 4), code & 15);
                if size > 1 {
                    return None;
                }
                let is_positive = self.bits(state.at, 1) != 0;
                if size == 1 {
                    state.at += 1;
                } else if run < 15 {
                    state.empty = (1 << run) + self.bits(state.at, run);
                    state.at += run;
                    break;
                }
                let mut zeros = !known & band_mask(k, self.to);
                for _ in 0..run {
                    zeros &= zeros.wrapping_sub(1);
                }
                if zeros == 0 {
                    return None;
                }
                let target = zeros.trailing_zeros() as usize;
                state.at = self.correct(state.at, known & band_mask(k, target), touched.as_mut());
                if size == 1 {
                    added += 1;
                    if let Some(touched) = &mut touched {
                        let value = 1 << self.low_bit;
                        touched.block[target & 63] = if is_positive { value } else { -value };
                        *touched.nonzero |= 1 << target;
                    }
                }
                k = target + 1;
            }
        }
        if state.empty > 0 {
            state.at = self.correct(state.at, known & band_mask(k, self.to), touched.as_mut());
            state.empty -= 1;
        }
        Some(added.min(LEVELS as u8 - 1))
    }

    fn end(&self) -> usize {
        self.scan.bytes.len() * 8
    }

    /// Refines the blocks of `plane` that can be read and gives the range of those that cannot; `unknown` are blocks that are wrong already.
    pub(super) fn read(&self, plane: &mut Plane, unknown: Option<&Range<usize>>) -> Option<Range<usize>> {
        let total = self.grid.len();
        let details: Vec<u8> = (0..total).map(|n| detail_of(plane, self.grid.at(n), 0)).collect();
        let mut states = Vec::with_capacity(total);
        let mut added = Vec::with_capacity(total);
        let mut state = State::default();
        while added.len() < total {
            let before = state;
            let Some(new) = self.block(&mut state, plane.ac_nonzero[self.grid.at(added.len())], None) else {
                break;
            };
            if state.at > self.end() {
                break;
            }
            states.push(before);
            added.push(new);
        }
        let is_at_end = added.len() == total && self.is_end(state);
        let pairs = |count: usize| added.iter().copied().zip(details.iter().copied()).take(count);
        let (mut front, mut against) = (added.len(), 0);
        for _ in 0..LEARNED {
            (front, against) = Evidence::of(pairs(front)).front_end(pairs(added.len()));
        }
        let evidence = Evidence::of(pairs(front));
        // what is wrong already makes everything behind it wrong
        front = unknown.map_or(front, |unknown| unknown.start.min(front));
        if against < CLEAR && is_at_end && unknown.is_none() {
            self.apply(plane, State::default(), 0..total);
            return None;
        }
        states.push(state);
        let tail = if self.scan.has_end {
            self.tail(plane, &evidence, &details, front, states[front], unknown)
        } else {
            None
        };
        self.apply(plane, State::default(), 0..front);
        let (place, state) = tail.unwrap_or((total, State::default()));
        self.apply(plane, state, place..total);
        (front < place).then_some(front..place)
    }

    fn apply(&self, plane: &mut Plane, mut state: State, places: Range<usize>) {
        for n in places {
            let at = self.grid.at(n);
            let known = plane.ac_nonzero[at];
            let touched = Touched {
                block: &mut plane.blocks[at],
                nonzero: &mut plane.ac_nonzero[at],
            };
            if self.block(&mut state, known, Some(touched)).is_none() {
                break;
            }
        }
    }

    /// The evidence of up to `count` blocks from `place` on, and the state behind them.
    fn judged(
        &self,
        plane: &Plane,
        evidence: &Evidence,
        details: &[u8],
        (place, mut state): (usize, State),
        (count, least): (usize, i64),
    ) -> Option<(i64, State)> {
        let mut sum = 0;
        for n in place..(place + count).min(self.grid.len()) {
            self.tried.set(self.tried.get() + 1);
            let new = self.block(&mut state, plane.ac_nonzero[self.grid.at(n)], None)?;
            if state.at > self.end() {
                return None;
            }
            sum += evidence.for_block(new, details[n]);
            if sum < least {
                return None;
            }
        }
        Some((sum, state))
    }

    /// The first block behind the damage and its state.
    fn tail(
        &self,
        plane: &Plane,
        evidence: &Evidence,
        details: &[u8],
        front: usize,
        damage: State,
        unknown: Option<&Range<usize>>,
    ) -> Option<(usize, State)> {
        /// Bytes that damage may have overwritten, sectors and a little more; lost ones take none.
        const OVERWRITTEN: [usize; 7] = [0, 0x240, 0x440, 0x1080, 0x2080, 0x4080, 0x1_0100];
        /// Blocks behind those that are known to be wrong, as their end is not sure.
        const BEHIND: [usize; 4] = [0, 8, 40, 200];
        /// Blocks behind the damage that may be the first one read, besides those for the overwritten bytes.
        const LOST: usize = 3000;
        let total = self.grid.len();
        let per_block = (damage.at / front.max(1)).max(1);
        let starts = (STARTS.0 * per_block).max(STARTS.1);
        let mut finalists = 0;
        // the first one that reads on to the end of the scan keeps the most
        let mut is_right = |place: usize, at: usize| {
            if self.tried.get() > MOST_READ {
                return false;
            }
            let judged = |look| self.judged(plane, evidence, details, (place, State { at, empty: 0 }), look);
            if judged((FIRST_LOOK, -NOT_CLEAR)).is_none()
                || judged((SECOND_LOOK, -NOT_CLEAR)).is_none_or(|(sum, _)| sum <= 0)
            {
                return false;
            }
            finalists += 1;
            finalists < FINALISTS && judged((total, i64::MIN)).is_some_and(|(_, state)| self.is_end(state))
        };
        let found = |place, at| Some((place, State { at, empty: 0 }));
        if let Some(unknown) = unknown {
            if unknown.end == total {
                return None;
            }
            for place in BEHIND.map(|blocks| unknown.end + blocks) {
                for at in (damage.at..self.end()).take(unknown.len() * per_block * 4 + starts) {
                    if place + FIRST_LOOK < total && is_right(place, at) {
                        return found(place, at);
                    }
                }
            }
        }
        for skipped in OVERWRITTEN {
            let from = damage.at + skipped * 8;
            let blocks = skipped * 8 / per_block;
            let places = if skipped == 0 {
                front.saturating_sub(SECOND_LOOK / 4)..front + LOST
            } else {
                front + blocks / 2..front + 2 * blocks
            };
            for place in places.start..places.end.min(total.saturating_sub(FIRST_LOOK)) {
                for at in from..(from + starts).min(self.end()) {
                    if is_right(place, at) {
                        return found(place, at);
                    }
                }
            }
        }
        None
    }

    fn is_end(&self, state: State) -> bool {
        state.empty == 0 && (self.end()..=self.end() + BITS_OF_PADDING).contains(&(state.at + BITS_OF_PADDING))
    }
}
