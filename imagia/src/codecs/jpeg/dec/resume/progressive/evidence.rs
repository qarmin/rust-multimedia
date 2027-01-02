//! Whether the coefficients that a scan gives a block go with what is known about the block: both are small in a smooth part of the picture and large in others.

use super::super::super::Plane;

/// Blocks are told apart by so many steps of what is known and of what is new.
pub(super) const LEVELS: usize = 24;
/// Evidence is counted in this many parts of a bit.
pub(super) const BIT: i32 = 16;
/// Rounds of learning from the blocks that are in their place and finding them by what was learned.
pub(super) const LEARNED: usize = 3;
const MOST: i32 = 8 * BIT;

/// What speaks for the place of a block, in parts of a [`BIT`].
pub(super) struct Evidence {
    table: [[i32; LEVELS]; LEVELS],
}

/// The binary logarithm in parts of [`BIT`].
fn log2(value: usize) -> i32 {
    let whole = value.max(1).ilog2();
    let rest = (value.max(1) << (usize::BITS - 1 - whole)) << 1;
    whole as i32 * BIT + (rest >> (usize::BITS - BIT.ilog2())) as i32
}

impl Evidence {
    /// Learns from pairs of what is new and what was known.
    pub(super) fn of(pairs: impl Iterator<Item = (u8, u8)>) -> Self {
        /// Keeps the fractions of a block.
        const PARTS: usize = 1 << 8;
        let mut counts = [[0_usize; LEVELS]; LEVELS];
        let mut of_new = [1_usize; LEVELS];
        for (new, known) in pairs {
            counts[usize::from(known)][usize::from(new)] += 1;
            of_new[usize::from(new)] += 1;
        }
        let total: usize = of_new.iter().sum();
        let table = counts.map(|row| {
            let of_known = row.iter().sum::<usize>() + 1;
            core::array::from_fn(|n| {
                // as if there had been one more block of the usual kind
                let usual = of_new[n] * PARTS / total;
                let seen = log2(row[n] * PARTS + usual) - log2(of_known);
                (seen - log2(usual)).clamp(-MOST, MOST)
            })
        });
        Self { table }
    }

    pub(super) fn for_block(&self, new: u8, known: u8) -> i64 {
        self.table[usize::from(known)][usize::from(new)].into()
    }

    /// The blocks up to the one from which on the evidence speaks against the rest, and how much it does.
    pub(super) fn front_end(&self, pairs: impl Iterator<Item = (u8, u8)>) -> (usize, i64) {
        let (mut sum, mut best, mut end) = (0, 0, 0);
        for (n, (new, known)) in pairs.enumerate() {
            sum += self.for_block(new, known);
            if sum >= best {
                (best, end) = (sum, n + 1);
            }
        }
        (end, best - sum)
    }
}

pub(super) const fn bits_of(value: i32) -> u32 {
    i32::BITS - value.unsigned_abs().leading_zeros()
}

/// The step for a sum of sizes of coefficients: every one of the small sums, then two for each doubling.
pub(super) fn step_of(sum: u32) -> u8 {
    const SMALL: u32 = 8;
    let step = if sum < SMALL {
        sum
    } else {
        let doublings = sum.ilog2();
        2 * doublings + (sum >> (doublings - 1) & 1) + 2
    };
    step.min(LEVELS as u32 - 1) as u8
}

/// How many and how large the known AC coefficients of a block are, with `more` from elsewhere.
pub(super) fn detail_of(plane: &Plane, place: usize, more: u32) -> u8 {
    let mut known = plane.ac_nonzero[place];
    let mut sum = more;
    while known != 0 {
        sum += bits_of(plane.blocks[place][known.trailing_zeros() as usize & 63].into());
        known &= known - 1;
    }
    step_of(sum)
}
