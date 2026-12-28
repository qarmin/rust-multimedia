//! Constrained directional enhancement filter (specification section 7.15) for 4:2:0 frames. The search of the direction is adapted from rav1d.

#![allow(
    clippy::inline_always,
    clippy::allow_attributes,
    reason = "only code that is inlined into a function with target features is compiled for them"
)]

use super::{picture::Plane, pixel::Pixel};

pub const MAX_SEC_CODED: u8 = 3;
const DIRECTIONS: [[(i32, i32); 2]; 8] = [
    [(-1, 1), (-2, 2)],
    [(0, 1), (-1, 2)],
    [(0, 1), (0, 2)],
    [(0, 1), (1, 2)],
    [(1, 1), (2, 2)],
    [(1, 0), (2, 1)],
    [(1, 0), (2, 0)],
    [(1, 0), (2, -1)],
];
const PRI_TAPS: [[i32; 2]; 2] = [[4, 2], [3, 3]];
const SEC_TAPS: [i32; 2] = [2, 1];
const MAX_VAR_SHIFT: u32 = 12;
const DIV_TABLE: [i32; 7] = [840, 420, 280, 210, 168, 140, 120];
const SIDE: usize = 8;

/// Primary and secondary strengths as they are coded.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Strength {
    pub luma: (u8, u8),
    pub chroma: (u8, u8),
}

fn sec_value(coded: u8) -> i32 {
    i32::from(coded + u8::from(coded == MAX_SEC_CODED))
}

/// Direction and variance of an 8x8 luma block.
pub fn find_dir<S: Pixel>(p: &Plane<S>, x0: usize, y0: usize) -> (usize, u32) {
    let mut hv = [[0i32; 8]; 2];
    let mut diag = [[0i32; 15]; 2];
    let mut alt = [[0i32; 11]; 4];
    for y in 0..SIDE {
        for x in 0..SIDE {
            let px = (p.data[(y0 + y) * p.w + x0 + x].get() >> S::MORE_BITS) - 128;
            diag[0][y + x] += px;
            alt[0][y + (x >> 1)] += px;
            hv[0][y] += px;
            alt[1][3 + y - (x >> 1)] += px;
            diag[1][7 + y - x] += px;
            alt[2][3 - (y >> 1) + x] += px;
            hv[1][x] += px;
            alt[3][(y >> 1) + x] += px;
        }
    }
    let mut cost = [0u32; 8];
    for n in 0..8 {
        cost[2] = cost[2].wrapping_add((hv[0][n] * hv[0][n]) as u32);
        cost[6] = cost[6].wrapping_add((hv[1][n] * hv[1][n]) as u32);
    }
    cost[2] = cost[2].wrapping_mul(105);
    cost[6] = cost[6].wrapping_mul(105);
    for n in 0..7 {
        let d = DIV_TABLE[n];
        cost[0] = cost[0].wrapping_add(((diag[0][n] * diag[0][n] + diag[0][14 - n] * diag[0][14 - n]) * d) as u32);
        cost[4] = cost[4].wrapping_add(((diag[1][n] * diag[1][n] + diag[1][14 - n] * diag[1][14 - n]) * d) as u32);
    }
    cost[0] = cost[0].wrapping_add((diag[0][7] * diag[0][7] * 105) as u32);
    cost[4] = cost[4].wrapping_add((diag[1][7] * diag[1][7] * 105) as u32);
    for n in 0..4 {
        let c = &mut cost[n * 2 + 1];
        for m in 0..5 {
            *c = c.wrapping_add((alt[n][3 + m] * alt[n][3 + m]) as u32);
        }
        *c = c.wrapping_mul(105);
        for m in 0..3 {
            let d = DIV_TABLE[2 * m + 1];
            *c = c.wrapping_add(((alt[n][m] * alt[n][m] + alt[n][10 - m] * alt[n][10 - m]) * d) as u32);
        }
    }
    let mut best = 0;
    for n in 0..8 {
        if cost[n] > cost[best] {
            best = n;
        }
    }
    (best, cost[best].wrapping_sub(cost[best ^ 4]) >> 10)
}

fn adjust_strength(strength: i32, var: u32) -> i32 {
    if var == 0 {
        return 0;
    }
    let i = if var >> 6 != 0 {
        (var >> 6).ilog2().min(MAX_VAR_SHIFT) as i32
    } else {
        0
    };
    (strength * (4 + i) + 8) >> 4
}

const PAD: usize = 3;
/// Far enough from every sample that no filter gives it a weight.
const UNAVAILABLE: i16 = 1 << 14;

/// A plane with a border of unavailable samples, so that taps need no checks.
pub struct PaddedPlane {
    stride: usize,
    /// Bits of the samples beyond those of a byte.
    more_bits: u32,
    data: Vec<i16>,
}

impl PaddedPlane {
    pub fn new<S: Pixel>(plane: &Plane<S>) -> Self {
        let stride = plane.w + 2 * PAD;
        let mut data = vec![UNAVAILABLE; stride * (plane.h + 2 * PAD)];
        for (to, from) in data[PAD * stride..]
            .chunks_exact_mut(stride)
            .zip(plane.data.chunks_exact(plane.w))
        {
            for (to, &from) in to[PAD..].iter_mut().zip(from) {
                *to = from.get() as i16;
            }
        }
        Self {
            stride,
            more_bits: S::MORE_BITS,
            data,
        }
    }

    /// A block of `SIZE` squared samples whose corner lies this far from that of the block at `x`, `y`.
    fn block<const SIZE: usize>(&self, x: usize, y: usize, (down, across): (i32, i32)) -> [[i16; SIZE]; SIZE] {
        let (x, y) = (
            (x + PAD).wrapping_add_signed(across as isize),
            (y + PAD).wrapping_add_signed(down as isize),
        );
        std::array::from_fn(|row| {
            let start = (y + row) * self.stride + x;
            self.data[start..].first_chunk().copied().expect("a border")
        })
    }
}

pub type Block<const SIZE: usize> = [[i16; SIZE]; SIZE];

/// What the taps of one kind add up to for a block.
#[derive(Clone, Copy)]
pub struct Sums<const SIZE: usize> {
    sum: Block<SIZE>,
    highest: Block<SIZE>,
    lowest: Block<SIZE>,
}

impl<const SIZE: usize> Sums<SIZE> {
    const fn new(center: Block<SIZE>) -> Self {
        Self {
            sum: [[0; SIZE]; SIZE],
            highest: center,
            lowest: center,
        }
    }

    fn add(&mut self, center: &Block<SIZE>, other: &Block<SIZE>, weight: i16, strength: i16, shift: u32) {
        #[cfg(target_arch = "x86_64")]
        if is_x86_feature_detected!("avx2") {
            // SAFETY: the processor has it
            unsafe { self.add_avx2(center, other, weight, strength, shift) };
            return;
        }
        self.add_any(center, other, weight, strength, shift);
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn add_avx2(&mut self, center: &Block<SIZE>, other: &Block<SIZE>, weight: i16, strength: i16, shift: u32) {
        self.add_any(center, other, weight, strength, shift);
    }

    #[inline(always)]
    fn add_any(&mut self, center: &Block<SIZE>, other: &Block<SIZE>, weight: i16, strength: i16, shift: u32) {
        let from = center.as_flattened().iter().zip(other.as_flattened());
        let to = self.sum.as_flattened_mut().iter_mut();
        let to = to
            .zip(self.highest.as_flattened_mut())
            .zip(self.lowest.as_flattened_mut());
        for (((sum, highest), lowest), (&center, &other)) in to.zip(from) {
            let difference = other - center;
            let size = difference.abs();
            let limited = (strength - (size >> shift)).max(0).min(size);
            *sum += weight * if difference < 0 { -limited } else { limited };
            *highest = (*highest).max(if other == UNAVAILABLE { center } else { other });
            *lowest = (*lowest).min(other);
        }
    }

    /// The samples `center` with the taps of both kinds.
    #[inline]
    fn finish(&self, other: &Self, center: &Block<SIZE>) -> Block<SIZE> {
        std::array::from_fn(|row| {
            std::array::from_fn(|column| {
                let sum = self.sum[row][column] + other.sum[row][column];
                let value = center[row][column] + ((8 + sum - i16::from(sum < 0)) >> 4);
                let lowest = self.lowest[row][column].min(other.lowest[row][column]);
                let highest = self.highest[row][column].max(other.highest[row][column]);
                value.max(lowest).min(highest)
            })
        })
    }
}

fn shift_of(strength: i32, damping: i32) -> u32 {
    (damping - strength.ilog2() as i32).max(0) as u32
}

/// A block that is filtered with several strengths. What the taps of one kind add up to is kept for the other strengths of the other kind.
pub struct Filter<'a, const SIZE: usize> {
    plane: &'a PaddedPlane,
    place: (usize, usize),
    center: Block<SIZE>,
    damping: i32,
    direction: usize,
    variance: Option<u32>,
    primary: Vec<(i32, Sums<SIZE>)>,
    secondary: Vec<((i32, usize), Sums<SIZE>)>,
}

impl<const SIZE: usize> Filter<'_, SIZE> {
    fn sums(&self, direction: usize, taps: [i32; 2], strength: i32) -> Sums<SIZE> {
        let mut sums = Sums::new(self.center);
        self.add(&mut sums, direction, taps, strength);
        sums
    }

    fn add(&self, sums: &mut Sums<SIZE>, direction: usize, taps: [i32; 2], strength: i32) {
        if strength == 0 {
            return;
        }
        let shift = shift_of(strength, self.damping);
        for ((down, across), weight) in DIRECTIONS[direction & 7].into_iter().zip(taps) {
            for offset in [(down, across), (-down, -across)] {
                let other = self.plane.block(self.place.0, self.place.1, offset);
                sums.add(&self.center, &other, weight as i16, strength as i16, shift);
            }
        }
    }

    /// The strength of the primary taps after what the variance of the block does to it.
    fn adjusted(&self, primary: u8) -> i32 {
        let primary = i32::from(primary) << self.plane.more_bits;
        self.variance
            .map_or(primary, |variance| adjust_strength(primary, variance))
    }

    /// Whether two primary strengths do the same.
    pub fn is_same(&self, a: u8, b: u8) -> bool {
        let of = |primary: u8| (self.adjusted(primary), primary == 0);
        of(a) == of(b)
    }

    /// The samples with a strength as it is coded; none when it changes nothing.
    pub fn run(&mut self, (primary, secondary): (u8, u8)) -> Option<Block<SIZE>> {
        let adjusted = self.adjusted(primary);
        let secondary = sec_value(secondary) << self.plane.more_bits;
        if adjusted == 0 && secondary == 0 {
            return None;
        }
        let direction = if primary == 0 { 0 } else { self.direction };
        let first = self.primary.iter().position(|known| known.0 == adjusted);
        let first = first.unwrap_or_else(|| {
            let sums = self.sums(
                direction,
                PRI_TAPS[(adjusted >> self.plane.more_bits & 1) as usize],
                adjusted,
            );
            self.primary.push((adjusted, sums));
            self.primary.len() - 1
        });
        let kind = (secondary, direction);
        let second = self.secondary.iter().position(|known| known.0 == kind);
        let second = second.unwrap_or_else(|| {
            let mut sums = self.sums(direction + 2, SEC_TAPS, secondary);
            self.add(&mut sums, direction + 6, SEC_TAPS, secondary);
            self.secondary.push((kind, sums));
            self.secondary.len() - 1
        });
        Some(self.primary[first].1.finish(&self.secondary[second].1, &self.center))
    }
}

/// A block of 8x8 luma samples and all that the filter wants to know of it.
#[derive(Clone, Copy)]
pub struct Place {
    pub x: usize,
    pub y: usize,
    direction: usize,
    variance: u32,
}

impl Place {
    pub fn new<S: Pixel>(luma: &Plane<S>, x: usize, y: usize) -> Self {
        let (direction, variance) = find_dir(luma, x, y);
        Self {
            x,
            y,
            direction,
            variance,
        }
    }

    fn filter<'a, const SIZE: usize>(
        &self,
        plane: &'a PaddedPlane,
        place: (usize, usize),
        damping: i32,
        variance: Option<u32>,
    ) -> Filter<'a, SIZE> {
        Filter {
            plane,
            place,
            center: plane.block(place.0, place.1, (0, 0)),
            damping: damping + plane.more_bits as i32,
            direction: self.direction,
            variance,
            primary: Vec::new(),
            secondary: Vec::new(),
        }
    }

    pub fn luma<'a>(&self, plane: &'a PaddedPlane, damping: i32) -> Filter<'a, 8> {
        self.filter(plane, (self.x, self.y), damping, Some(self.variance))
    }

    pub fn chroma<'a>(&self, plane: &'a PaddedPlane, damping: i32) -> Filter<'a, 4> {
        self.filter(plane, (self.x / 2, self.y / 2), damping - 1, None)
    }
}
