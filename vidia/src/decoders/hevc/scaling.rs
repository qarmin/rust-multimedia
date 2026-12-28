//! Scaling lists, ITU-T H.265 clauses 7.3.4 and 7.4.5.

use crate::decoders::hevc::{
    fault::{Outcome, ensure},
    scan::diagonal,
    unit::Fields,
};

const SIZES: usize = 4;
/// Three planes for intra and three for inter prediction.
const MATRICES: usize = 6;
const ENTRIES: usize = 64;
const FLAT: u8 = 16;

/// Table 7-6
const INTRA_DEFAULT: [u8; ENTRIES] = [
    16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 17, 16, 17, 16, 17, 18, 17, 18, 18, 17, 18, 21, 19, 20, 21, 20, 19, 21, 24,
    22, 22, 24, 24, 22, 22, 24, 25, 25, 27, 30, 27, 25, 25, 29, 31, 35, 35, 31, 29, 36, 41, 44, 41, 36, 47, 54, 54, 47,
    65, 70, 65, 88, 88, 115,
];
const INTER_DEFAULT: [u8; ENTRIES] = [
    16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 17, 17, 17, 17, 17, 18, 18, 18, 18, 18, 18, 20, 20, 20, 20, 20, 20, 20, 24,
    24, 24, 24, 24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 28, 28, 28, 28, 28, 28, 33, 33, 33, 33, 33, 41, 41, 41, 41,
    54, 54, 54, 71, 71, 91,
];

#[derive(Clone, Copy)]
struct List {
    /// In the order of the diagonal scan.
    entries: [u8; ENTRIES],
    dc: u8,
}

impl List {
    const fn default_of(size: usize, matrix: usize) -> Self {
        let entries = match (size, matrix) {
            (0, _) => [FLAT; ENTRIES],
            (_, 0..3) => INTRA_DEFAULT,
            _ => INTER_DEFAULT,
        };
        Self { entries, dc: FLAT }
    }
}

/// Factors of all transform sizes, ready for the use with a coefficient at `y * size + x`.
pub struct ScalingFactors {
    factors: Box<[u8]>,
}

impl ScalingFactors {
    /// Factors of one matrix of every size.
    const STRIDE: usize = 16 + 64 + 256 + 1024;

    pub fn standard() -> Self {
        Self::from_lists(&std::array::from_fn(|size| {
            std::array::from_fn(|matrix| List::default_of(size, matrix))
        }))
    }

    pub fn parse(fields: &mut Fields<'_>) -> Outcome<Self> {
        const INVALID: &str = "HEVC scaling list";
        let mut lists: [[List; MATRICES]; SIZES] =
            std::array::from_fn(|size| std::array::from_fn(|matrix| List::default_of(size, matrix)));
        for size in 0..SIZES {
            let step = if size == SIZES - 1 { 3 } else { 1 };
            for matrix in (0..MATRICES).step_by(step) {
                if !fields.flag() {
                    let distance = fields.up_to((matrix / step) as u32, INVALID)? as usize * step;
                    lists[size][matrix] = if distance == 0 {
                        List::default_of(size, matrix)
                    } else {
                        lists[size][matrix - distance]
                    };
                    continue;
                }
                let list = &mut lists[size][matrix];
                let mut next = 8;
                if size > 1 {
                    next = fields.between(-7, 247, INVALID)? + 8;
                    list.dc = next as u8;
                }
                for entry in &mut list.entries[..ENTRIES.min(16 << (2 * size))] {
                    next = (next + fields.between(-128, 127, INVALID)? + 256) % 256;
                    ensure(next > 0, INVALID)?;
                    *entry = next as u8;
                }
            }
        }
        // chroma of 4:4:4 has transforms of 32x32 as well
        for matrix in [1, 2, 4, 5] {
            lists[SIZES - 1][matrix] = lists[SIZES - 2][matrix];
        }
        Ok(Self::from_lists(&lists))
    }

    fn from_lists(lists: &[[List; MATRICES]; SIZES]) -> Self {
        let mut factors = vec![0; Self::STRIDE * MATRICES].into_boxed_slice();
        for (size, lists) in lists.iter().enumerate() {
            let log2_side = size + 2;
            let log2_stored = log2_side.min(3);
            let scan = diagonal(log2_stored);
            for (matrix, list) in lists.iter().enumerate() {
                let start = Self::start(log2_side, matrix);
                let target = &mut factors[start..][..1 << (2 * log2_side)];
                let mut stored = [0; ENTRIES];
                for (&place, &entry) in scan.iter().zip(&list.entries) {
                    stored[usize::from(place)] = entry;
                }
                let shift = log2_side - log2_stored;
                for (index, factor) in target.iter_mut().enumerate() {
                    let (x, y) = (index & ((1 << log2_side) - 1), index >> log2_side);
                    *factor = stored[(y >> shift) << log2_stored | x >> shift];
                }
                if size > 1 {
                    target[0] = list.dc;
                }
            }
        }
        Self { factors }
    }

    /// The sizes in front of this one take 16, 80 and 336 places.
    const fn start(log2_side: usize, matrix: usize) -> usize {
        matrix * Self::STRIDE + ((1 << (2 * log2_side)) - 16) / 3
    }

    #[inline]
    pub fn of(&self, log2_side: usize, matrix: usize) -> &[u8] {
        &self.factors[Self::start(log2_side, matrix)..][..1 << (2 * log2_side)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_factors() {
        let factors = ScalingFactors::standard();
        assert!(factors.of(2, 5).iter().all(|&factor| factor == 16));
        assert_eq!(factors.of(3, 0)[63], 115);
        assert_eq!(factors.of(5, 3)[1023], 91);
        assert_eq!(factors.of(4, 1)[0], 16);
        // position (7, 0) is the 36th of the scan
        assert_eq!(factors.of(3, 0)[7], INTRA_DEFAULT[35]);
    }
}
