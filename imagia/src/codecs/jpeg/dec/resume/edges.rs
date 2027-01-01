//! The outermost samples of blocks, by which neighbours are recognized.

use super::{super::Coefficients, Layout, Mcus, Offsets};
use crate::prelude::*;

pub(super) const SIDE: usize = 8;
/// Keeps sums of samples and offsets small.
const MOST_LEVEL: i32 = 1 << 14;
const SCALE_BITS: u32 = 13;
/// `cos(k * pi / 16) / 2` for `k` up to 8, scaled by `1 << SCALE_BITS`.
const HALF_COS: [i32; 9] = [4096, 4017, 3784, 3406, 2896, 2276, 1567, 799, 0];

const fn basis(x: usize, u: usize) -> i32 {
    if u == 0 {
        return HALF_COS[4];
    }
    let turn = (2 * x + 1) * u % 32;
    let turn = if turn > 16 { 32 - turn } else { turn };
    if turn > 8 { -HALF_COS[16 - turn] } else { HALF_COS[turn] }
}

const BASIS: [[i32; SIDE]; SIDE] = {
    let mut table = [[0; SIDE]; SIDE];
    let mut x = 0;
    while x < SIDE {
        let mut u = 0;
        while u < SIDE {
            table[x][u] = basis(x, u);
            u += 1;
        }
        x += 1;
    }
    table
};

/// Row `y` of the samples of a block without its DC value.
fn row(block: &[i16; 64], quant: &[u16; 64], y: usize) -> [i16; SIDE] {
    let mut columns = [0; SIDE];
    for (v, (values, steps)) in block
        .as_chunks::<SIDE>()
        .0
        .iter()
        .zip(quant.as_chunks::<SIDE>().0)
        .enumerate()
    {
        for (u, column) in columns.iter_mut().enumerate() {
            if (u, v) != (0, 0) {
                *column += i32::from(values[u]) * i32::from(steps[u]) * BASIS[y][v];
            }
        }
    }
    core::array::from_fn(|x| {
        let sum: i32 = columns
            .iter()
            .zip(&BASIS[x])
            .map(|(&c, &b)| (c >> SCALE_BITS) * b)
            .sum();
        (sum >> SCALE_BITS) as i16
    })
}

/// The mean of column `x` of the samples of a block without its DC value: the rows with a wave over the height cancel out.
fn column_mean(block: &[i16; 64], quant: &[u16; 64], x: usize) -> i32 {
    let sum: i32 = (1..SIDE)
        .map(|u| i32::from(block[u]) * i32::from(quant[u]) * BASIS[x][u])
        .sum();
    ((sum >> SCALE_BITS) * BASIS[0][0]) >> SCALE_BITS
}

/// What the AC values add to the mean of the samples along every side of a block, in parts of a sample: [`SIDE_SCALE`] of them are one.
pub(super) struct Sides {
    pub left: i32,
    pub right: i32,
    pub top: i32,
    pub bottom: i32,
}

pub(super) const SIDE_SCALE: i32 = 16;

impl Sides {
    pub(super) fn of(block: &[i16; 64], quant: &[u16; 64]) -> Self {
        /// More than any picture of 8 bits gives.
        const MOST_VALUE: i32 = 1 << 12;
        // the waves along a side cancel out
        let mean = |step: usize, x: usize| {
            let sum: i32 = (1..SIDE)
                .map(|u| {
                    let value = i32::from(block[u * step]) * i32::from(quant[u * step]);
                    value.clamp(-MOST_VALUE, MOST_VALUE) * BASIS[x][u]
                })
                .sum();
            ((sum >> SCALE_BITS) * BASIS[0][0] * SIDE_SCALE) >> SCALE_BITS
        };
        Self {
            left: mean(1, 0),
            right: mean(1, SIDE - 1),
            top: mean(SIDE, 0),
            bottom: mean(SIDE, SIDE - 1),
        }
    }
}

/// The top and bottom rows of samples of every MCU, one component after the other.
pub(super) struct Edges {
    top: Vec<i16>,
    bottom: Vec<i16>,
    /// Samples of one MCU in `top` and `bottom`.
    pub width: usize,
    /// Means of the first and the last column of samples of every MCU by component.
    sides: Vec<[Offsets; 2]>,
    /// The component of every group of [`SIDE`] samples.
    pub components: Vec<usize>,
}

impl Edges {
    pub(super) fn new(layout: &Layout, mcus: &Mcus, coefficients: &Coefficients) -> Self {
        let last_row = |component: usize| coefficients.comps[component].v - 1;
        let upper: Vec<usize> = (0..layout.kinds.len()).filter(|&n| layout.kinds[n].at.1 == 0).collect();
        let lower: Vec<usize> = (0..layout.kinds.len())
            .filter(|&n| layout.kinds[n].at.1 == last_row(layout.kinds[n].component))
            .collect();
        let edge = |chosen: &[usize], y: usize| {
            let mut out = Vec::with_capacity(mcus.dc.len() / layout.kinds.len() * chosen.len() * SIDE);
            for (blocks, dc) in mcus
                .blocks
                .chunks_exact(layout.kinds.len())
                .zip(mcus.dc.chunks_exact(layout.kinds.len()))
            {
                for &n in chosen {
                    let quant = &layout.quant[layout.kinds[n].quant];
                    let level = level(dc[n], quant[0]);
                    out.extend(
                        row(&blocks[n], quant, y)
                            .map(|sample| (i32::from(sample) + level).clamp(-MOST_LEVEL, MOST_LEVEL) as i16),
                    );
                }
            }
            out
        };
        let sides = mcus
            .blocks
            .chunks_exact(layout.kinds.len())
            .zip(mcus.dc.chunks_exact(layout.kinds.len()))
            .map(|(blocks, dc)| {
                let mut sides = [Offsets::default(); 2];
                for (n, kind) in layout.kinds.iter().enumerate() {
                    let quant = &layout.quant[kind.quant];
                    let component = &coefficients.comps[kind.component];
                    for (side, column, x) in [(0, 0, 0), (1, component.h - 1, SIDE - 1)] {
                        if kind.at.0 == column {
                            let mean = column_mean(&blocks[n], quant, x) + level(dc[n], quant[0]);
                            sides[side][kind.component] += mean / component.v as i32;
                        }
                    }
                }
                sides
            })
            .collect();
        Self {
            sides,
            top: edge(&upper, 0),
            bottom: edge(&lower, SIDE - 1),
            width: upper.len() * SIDE,
            components: upper.iter().map(|&n| layout.kinds[n].component).collect(),
        }
    }

    /// How much brighter `mcu` begins than the one before it ends.
    pub(super) fn jump(&self, mcu: usize) -> Offsets {
        let (left, right) = (&self.sides[mcu][0], &self.sides[mcu - 1][1]);
        core::array::from_fn(|component| left[component] - right[component])
    }

    pub(super) fn top(&self, mcu: usize) -> &[i16] {
        &self.top[mcu * self.width..][..self.width]
    }

    pub(super) fn bottom(&self, mcu: usize) -> &[i16] {
        &self.bottom[mcu * self.width..][..self.width]
    }
}

/// What a DC value adds to every sample of its block.
pub(super) fn level(dc: i32, step: u16) -> i32 {
    dc * i32::from(step) / SIDE as i32
}
