//! The order of the coefficients of a transform block, ITU-T H.265 clauses 6.5.3 to 6.5.5 and 7.4.9.11.

use std::sync::LazyLock;

pub const GROUP_SIDE: usize = 4;
/// Coefficients of a group.
pub const GROUP: usize = 16;
const LOG2_SIDES: usize = 4;
const LOG2_SMALLEST: usize = 2;
pub const MOST_GROUPS: usize = 64;
/// Contexts of `sig_coeff_flag` that a group chooses from.
pub const SIGNIFICANCE_CONTEXTS: usize = 9;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scan {
    Diagonal,
    Horizontal,
    Vertical,
}

const SCANS: [Scan; 3] = [Scan::Diagonal, Scan::Horizontal, Scan::Vertical];

/// Modes near the horizontal and the vertical one, whose blocks are scanned across the direction of the prediction.
const NEAR_HORIZONTAL: std::ops::RangeInclusive<u8> = 6..=14;
const NEAR_VERTICAL: std::ops::RangeInclusive<u8> = 22..=30;

impl Scan {
    /// Of a block with intra prediction.
    pub fn of_mode(mode: u8, log2_side: usize, is_luma: bool) -> Self {
        let has_choice = log2_side == 2 || (log2_side == 3 && is_luma);
        if has_choice && NEAR_HORIZONTAL.contains(&mode) {
            Self::Vertical
        } else if has_choice && NEAR_VERTICAL.contains(&mode) {
            Self::Horizontal
        } else {
            Self::Diagonal
        }
    }

    /// Column and row of all places of a square, in the order of the scan.
    fn places(self, side: usize) -> Vec<(usize, usize)> {
        let rows = (0..side).flat_map(|y| (0..side).map(move |x| (x, y)));
        match self {
            Self::Horizontal => rows.collect(),
            Self::Vertical => rows.map(|(x, y)| (y, x)).collect(),
            Self::Diagonal => (0..2 * side - 1)
                .flat_map(|sum| (0..=sum).map(move |x| (x, sum - x)))
                .filter(|&(x, y)| x < side && y < side)
                .collect(),
        }
    }
}

/// Which of the contexts of `sig_coeff_flag` a coefficient takes among those of its kind of block, by the groups next to its own that have
/// levels (one stands for that on the right, two for that below), 9.3.4.2.5.
const fn pattern(neighbours: usize, x: usize, y: usize) -> u8 {
    let distance = match neighbours {
        0 if x + y == 0 => 0,
        0 if x + y < 3 => 1,
        0 => 2,
        1 => y,
        2 => x,
        _ => 0,
    };
    if distance > 2 { 0 } else { 2 - distance as u8 }
}

/// Table 9-50
const SMALLEST_BLOCK: [u8; GROUP] = [0, 1, 4, 5, 2, 3, 4, 5, 6, 6, 8, 8, 7, 7, 8, 8];

/// The scan of a block of one size.
pub struct Order {
    pub log2_side: usize,
    pub scan: Scan,
    /// Index of every coefficient in rows, group by group.
    pub indices: Vec<u16>,
    /// Column and row of every group.
    pub groups: Vec<(u8, u8)>,
    /// Column and row in a group.
    pub places: [(u8, u8); GROUP],
    /// Contexts of the significance in a group relative to those of its kind of block, by the neighbours with levels.
    pub patterns: [[u8; GROUP]; 4],
}

impl Order {
    fn new(log2_side: usize, scan: Scan) -> Self {
        let side = 1 << log2_side;
        let narrow = |(x, y): (usize, usize)| (x as u8, y as u8);
        let (groups, places) = (scan.places(side / GROUP_SIDE), scan.places(GROUP_SIDE));
        let indices = groups
            .iter()
            .flat_map(|&(across, down)| {
                places
                    .iter()
                    .map(move |&(x, y)| ((down * GROUP_SIDE + y) * side + across * GROUP_SIDE + x) as u16)
            })
            .collect();
        let patterns: [[u8; GROUP]; 4] = std::array::from_fn(|neighbours| {
            std::array::from_fn(|place| {
                let (x, y) = places[place];
                if log2_side == LOG2_SMALLEST {
                    SMALLEST_BLOCK[y * GROUP_SIDE + x]
                } else {
                    pattern(neighbours, x, y)
                }
            })
        });
        Self {
            log2_side,
            scan,
            indices,
            groups: groups.into_iter().map(narrow).collect(),
            places: std::array::from_fn(|place| narrow(places[place])),
            patterns,
        }
    }

    pub fn of(log2_side: usize, scan: Scan) -> &'static Self {
        static ORDERS: LazyLock<Vec<Order>> = LazyLock::new(|| {
            SCANS
                .iter()
                .flat_map(|&scan| (0..LOG2_SIDES).map(move |size| Order::new(LOG2_SMALLEST + size, scan)))
                .collect()
        });
        &ORDERS[scan as usize * LOG2_SIDES + log2_side - LOG2_SMALLEST]
    }

    /// First context of the significance of the coefficients of a group in its kind of block. That of the first coefficient of a block is
    /// another one.
    pub fn significance_base(&self, group: usize, is_luma: bool) -> usize {
        const CHROMA: usize = 27;
        match (self.log2_side, is_luma) {
            (LOG2_SMALLEST, true) => 0,
            (LOG2_SMALLEST, false) => CHROMA,
            (3, false) => CHROMA + 9,
            (_, false) => CHROMA + 12,
            (log2_side, true) => {
                let of_size = match (log2_side, self.scan) {
                    (3, Scan::Diagonal) => 9,
                    (3, _) => 15,
                    _ => 21,
                };
                of_size + if group > 0 { 3 } else { 0 }
            }
        }
    }

    /// The same for the first coefficient of the block.
    pub const fn first_significance(is_luma: bool) -> usize {
        if is_luma { 0 } else { 27 }
    }

    /// Column and row of a coefficient in the order they are written in.
    pub fn coordinates(&self, group: usize, place: usize) -> (usize, usize) {
        let ((across, down), (x, y)) = (self.groups[group], self.places[place]);
        let of = |group: u8, place: u8| usize::from(group) * GROUP_SIDE + usize::from(place);
        match self.scan {
            Scan::Vertical => (of(down, y), of(across, x)),
            _ => (of(across, x), of(down, y)),
        }
    }
}

/// The groups of a block that have levels, by their place.
#[derive(Clone, Copy, Default)]
pub struct Occupied {
    rows: [u16; 8],
}

impl Occupied {
    pub fn insert(&mut self, (across, down): (u8, u8)) {
        self.rows[usize::from(down)] |= 1 << across;
    }

    /// One if the group on the right has levels, and two if that below has.
    #[inline]
    pub fn neighbours(&self, (across, down): (u8, u8)) -> usize {
        let right = self.rows[usize::from(down)] >> (across + 1) & 1;
        let below = self.rows.get(usize::from(down) + 1).map_or(0, |row| row >> across & 1);
        usize::from(right | below << 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagonal_goes_up_and_right() {
        let order = Order::of(3, Scan::Diagonal);
        assert_eq!(order.indices[..6], [0, 8, 1, 16, 9, 2]);
        // the second group is the one below
        assert_eq!(order.indices[16], 32);
        assert_eq!(order.groups, [(0, 0), (0, 1), (1, 0), (1, 1)]);
    }

    #[test]
    fn every_coefficient_has_one_place() {
        for scan in SCANS {
            for log2_side in 2..=5 {
                let mut indices = Order::of(log2_side, scan).indices.clone();
                indices.sort_unstable();
                assert!(indices.into_iter().eq(0..1 << (2 * log2_side)));
            }
        }
    }
}
