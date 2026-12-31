//! Damage inside of a chain that was read without a fault: from there on all MCUs are at another place and have another brightness, so for the length of one row they do not fit to the ones above them.

use super::{
    Chain,
    edges::Edges,
    place::{COST_SCALE, LEAST_MCUS, median, noise_bound},
};
use crate::prelude::*;

/// One part in so many of the row behind a seam has to differ from the one above, less the MCUs around it that do.
const CLEAR_CONTRAST: usize = 2;
/// The same when the number of MCUs is wrong, so that there has to be a seam.
const FAINT_CONTRAST: usize = 5;

/// The mean difference of every MCU of the chain to the one a row before it, from the second row on.
fn differences(edges: &Edges, chain: Chain, mcus_x: usize) -> Vec<i32> {
    (chain.first + mcus_x..chain.first + chain.count)
        .map(|mcu| {
            let (top, bottom) = (edges.top(mcu), edges.bottom(mcu - mcus_x));
            let sum: i32 = top
                .iter()
                .zip(bottom)
                .map(|(&t, &b)| (i32::from(t) - i32::from(b)).abs())
                .sum();
            sum * COST_SCALE / edges.width as i32
        })
        .collect()
}

/// Where the MCUs of a chain differ from the row above.
pub(super) struct Contrast {
    /// How many MCUs differ up to each one.
    sums: Vec<i32>,
    mcus_x: usize,
    count: usize,
}

impl Contrast {
    /// `None` when the chain is too short to tell.
    pub(super) fn new(edges: &Edges, chain: Chain, mcus_x: usize) -> Option<Self> {
        if chain.count < 2 * mcus_x || mcus_x < LEAST_MCUS {
            return None;
        }
        let differences = differences(edges, chain, mcus_x);
        let bound = noise_bound(median(&mut differences.clone()));
        let mut sums = vec![0; mcus_x + 1];
        let mut sum = 0;
        sums.extend(differences.iter().map(|&difference| {
            sum += i32::from(difference > bound);
            sum
        }));
        Some(Self {
            sums,
            mcus_x,
            count: chain.count,
        })
    }

    fn differing(&self, from: usize, to: usize) -> i32 {
        self.sums[to.min(self.count)] - self.sums[from.min(self.count)]
    }

    /// How many more MCUs differ in the row behind `at` than around it.
    pub(super) fn of(&self, at: usize) -> i32 {
        let (row, around) = (self.mcus_x, self.mcus_x / 2);
        self.differing(at, at + row)
            - self.differing(at.saturating_sub(around), at)
            - self.differing(at + row, at + row + around)
    }

    /// The numbers of the MCUs behind which a seam is possible at all.
    pub(super) fn faint(&self) -> impl Iterator<Item = usize> {
        let least = (self.mcus_x / FAINT_CONTRAST) as i32;
        (LEAST_MCUS..=self.count - LEAST_MCUS).filter(move |&at| self.of(at) >= least)
    }

    /// The clear seams, at most one for every row.
    fn clear(&self) -> Vec<usize> {
        let least = (self.mcus_x / CLEAR_CONTRAST) as i32;
        let mut seams = Vec::new();
        let mut at = LEAST_MCUS;
        while at + LEAST_MCUS <= self.count {
            if self.of(at) < least {
                at += 1;
                continue;
            }
            let best = (at..(at + self.mcus_x).min(self.count - LEAST_MCUS))
                .rev()
                .max_by_key(|&at| self.of(at))
                .unwrap_or(at);
            seams.push(best);
            at = best + self.mcus_x;
        }
        seams
    }
}

/// The parts of `chain` between its clear seams.
pub(super) fn split(edges: &Edges, chain: Chain, mcus_x: usize) -> Vec<Chain> {
    let seams = Contrast::new(edges, chain, mcus_x).map_or_else(Vec::new, |contrast| contrast.clear());
    let ends = seams.iter().copied().chain([chain.count]);
    let starts = [0].into_iter().chain(seams.iter().copied());
    starts
        .zip(ends)
        .map(|(from, to)| Chain {
            first: chain.first + from,
            count: to - from,
        })
        .collect()
}
