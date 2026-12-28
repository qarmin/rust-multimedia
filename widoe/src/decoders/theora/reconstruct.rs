//! From coefficients to samples: prediction of the DC coefficients, motion compensation and the loop filter (sections 7.8
//! to 7.10). Rows count from the bottom.

use wide::{i16x8, u8x16};

use super::{
    header::{Headers, Matrix8, PLANES},
    layout::{BLOCK, Layout, PlaneLayout},
    packet::{Picture, Reference, Vector},
    tokens::{COEFFICIENTS, Step, Tokens},
    transform::{self, Block},
};
use crate::decoders::common::interrupt;

/// Place in the block of each coefficient in the order of the stream.
#[rustfmt::skip]
const ZIGZAG: [u8; COEFFICIENTS] = [
     0,  1,  8, 16,  9,  2,  3, 10,
    17, 24, 32, 25, 18, 11,  4,  5,
    12, 19, 26, 33, 40, 48, 41, 34,
    27, 20, 13,  6,  7, 14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36,
    29, 22, 15, 23, 30, 37, 44, 51,
    58, 59, 52, 45, 38, 31, 39, 46,
    53, 60, 61, 54, 47, 55, 62, 63,
];

#[derive(Clone, Default)]
pub(super) struct Plane {
    pub(super) samples: Vec<u8>,
    pub(super) width: usize,
    height: usize,
}

pub(super) type Planes = [Plane; PLANES];

pub(super) fn empty_planes(layout: &Layout) -> Planes {
    layout.planes.map(|plane| Plane {
        samples: vec![0; plane.blocks() * COEFFICIENTS],
        width: plane.columns * BLOCK,
        height: plane.rows * BLOCK,
    })
}

/// The pictures that others are predicted from.
#[derive(Clone, Copy)]
pub(super) struct References<'r> {
    pub(super) last: &'r Planes,
    pub(super) golden: &'r Planes,
}

/// First step of each block, and its DC coefficient, which becomes the real one by prediction.
struct Starts {
    steps: Vec<Step>,
    dc: Vec<i16>,
}

fn read_starts(layout: &Layout, picture: &Picture, tokens: &mut Tokens) -> Starts {
    let mut starts = Starts {
        steps: vec![Step::End; layout.blocks.len()],
        dc: vec![0; layout.blocks.len()],
    };
    let blocks = layout.blocks.iter().map(|&block| block as usize);
    for block in blocks.filter(|&block| picture.is_coded[block]) {
        let step = tokens.next(0);
        starts.steps[block] = step;
        if let Step::Value(0, value) = step {
            starts.dc[block] = value;
        }
    }
    starts
}

/// Weights of the blocks on the left, below to the left, below and below to the right, and the shift behind their sum, by
/// which of them there are (table 7.47).
const WEIGHTS: [([i32; 4], u32); 16] = [
    ([0, 0, 0, 0], 0),
    ([1, 0, 0, 0], 0),
    ([0, 1, 0, 0], 0),
    ([1, 0, 0, 0], 0),
    ([0, 0, 1, 0], 0),
    ([1, 0, 1, 0], 1),
    ([0, 0, 1, 0], 0),
    ([29, -26, 29, 0], 5),
    ([0, 0, 0, 1], 0),
    ([75, 0, 0, 53], 7),
    ([0, 1, 0, 1], 1),
    ([75, 0, 0, 53], 7),
    ([0, 0, 1, 0], 0),
    ([75, 0, 0, 53], 7),
    ([0, 3, 10, 3], 4),
    ([29, -26, 29, 0], 5),
];

/// Between two questions whether to stop.
const BLOCKS_AT_ONCE: usize = 4096;

/// Turns the differences into the coefficients.
fn predict_dc(plane: &PlaneLayout, references: &[Option<Reference>], dc: &mut [i16]) {
    /// Predictions from three blocks may not be farther from any of them.
    const FARTHEST: i32 = 128;
    let mut last = [0_i16; 3];
    for row in 0..plane.rows {
        for column in 0..plane.columns {
            let block = plane.block_at(column, row);
            let Some(reference) = references[block] else { continue };
            let has_below = row > 0;
            let around = [
                (column > 0).then(|| block - 1),
                (column > 0 && has_below).then(|| block - plane.columns - 1),
                has_below.then(|| block - plane.columns),
                (column + 1 < plane.columns && has_below).then(|| block - plane.columns + 1),
            ];
            let around = around.map(|other| other.filter(|&other| references[other] == Some(reference)));
            let present = around
                .iter()
                .rev()
                .fold(0, |set, other| set << 1 | usize::from(other.is_some()));
            let values = around.map(|other| other.map_or(0, |other| i32::from(dc[other])));
            let predicted = if present == 0 {
                i32::from(last[reference as usize])
            } else {
                let (weights, shift) = WEIGHTS[present];
                let sum: i32 = values.iter().zip(weights).map(|(value, weight)| value * weight).sum();
                let mean = sum / (1 << shift);
                let [left, corner, below, _] = values;
                let near = [below, left, corner];
                let has_three = around[..3].iter().all(Option::is_some);
                let far = near.into_iter().find(|value| (mean - value).abs() > FARTHEST);
                far.filter(|_| has_three).unwrap_or(mean)
            };
            dc[block] = (i32::from(dc[block]) + predicted) as i16;
            last[reference as usize] = dc[block];
        }
    }
}

/// Factors for each kind of blocks, plane and level of a picture.
struct Quantizers(Vec<[[Matrix8; PLANES]; 2]>);

impl Quantizers {
    fn new(headers: &Headers, levels: &[usize]) -> Self {
        let of_level =
            |&level| [true, false].map(|is_intra| [0, 1, 2].map(|plane| headers.matrix(is_intra, plane, level)));
        Self(levels.iter().map(of_level).collect())
    }

    fn get(&self, is_intra: bool, plane: usize, choice: u8) -> &Matrix8 {
        &self.0[usize::from(choice)][usize::from(!is_intra)][plane]
    }
}

/// Reads the rest of a block and transforms it. The value tells the difference of all samples when there is only one.
fn read_residual(
    tokens: &mut Tokens,
    (mut step, dc): (Step, i16),
    factors: (&Matrix8, &Matrix8),
    block: &mut Block,
) -> Option<i16> {
    let (mut place, mut count) = (0, 0);
    let mut is_empty = true;
    while place < COEFFICIENTS {
        if place > 0 {
            step = tokens.next(place);
        }
        count = place;
        match step {
            Step::End => break,
            Step::Zeros(zeros) => place += usize::from(zeros),
            Step::Value(zeros, value) => {
                let at = place + usize::from(zeros);
                if at > 0 {
                    if std::mem::take(&mut is_empty) {
                        block.fill(0);
                    }
                    let to = usize::from(ZIGZAG[at.min(COEFFICIENTS - 1)]);
                    block[to] = (i32::from(value) * factors.1[to]) as i16;
                }
                place = at + 1;
                count = place;
            }
        }
    }
    let dc = i32::from(dc) * factors.0[0];
    if count < 2 {
        return Some(((dc + 15) >> 5) as i16);
    }
    if is_empty {
        block.fill(0);
    }
    block[0] = dc as i16;
    transform::inverse(block);
    None
}

type Lanes = i16x8;

/// Rows of samples, `stride` apart.
#[derive(Clone, Copy)]
struct Rows<'a> {
    samples: &'a [u8],
    stride: usize,
}

impl Rows<'_> {
    #[inline]
    fn get(self, row: usize) -> Lanes {
        load(self.samples, row * self.stride)
    }
}

#[inline]
fn load(samples: &[u8], start: usize) -> Lanes {
    let mut lanes = [0; 2 * BLOCK];
    lanes[..BLOCK].copy_from_slice(&samples[start..][..BLOCK]);
    Lanes::from_u8x16_low(u8x16::from(lanes))
}

/// Cuts numbers to the range of samples.
#[inline]
fn narrowed(values: Lanes) -> [u8; 2 * BLOCK] {
    u8x16::narrow_i16x8(values, values).to_array()
}

/// Samples of a block from (`x`, `y`) on; outside the picture the nearest one counts. `block` is only used then.
#[inline]
fn fetch<'a>(plane: &'a Plane, (x, y): (i32, i32), block: &'a mut [u8; COEFFICIENTS]) -> Rows<'a> {
    if let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y))
        && x + BLOCK <= plane.width
        && y + BLOCK <= plane.height
    {
        return Rows {
            samples: &plane.samples[y * plane.width + x..],
            stride: plane.width,
        };
    }
    for (line, out) in (y..).zip(block.as_chunks_mut::<BLOCK>().0) {
        let line = line.clamp(0, plane.height as i32 - 1) as usize;
        let samples = &plane.samples[line * plane.width..(line + 1) * plane.width];
        for (column, sample) in (x..).zip(out) {
            *sample = samples[column.clamp(0, plane.width as i32 - 1) as usize];
        }
    }
    Rows {
        samples: block,
        stride: BLOCK,
    }
}

/// Where a block is predicted from.
#[derive(Clone, Copy)]
struct Source<'a> {
    plane: &'a Plane,
    vector: Vector,
    /// Parts of a sample that the vector counts.
    units: [i32; 2],
}

/// Writes the sum of the prediction and the residual, which is the same everywhere if `same` tells it. Without a source
/// the prediction is the middle of the range. Between samples the two nearest ones count, along the diagonal when both
/// components of the vector are fractions.
fn put(plane: &mut Plane, (x, y): (usize, usize), source: Option<Source<'_>>, same: Option<i16>, residual: &Block) {
    /// Value that intra blocks are the difference to.
    const MIDDLE: Lanes = Lanes::splat(128);
    let width = plane.width;
    let target = &mut plane.samples[y * width + x..];
    let residual = |row: usize| same.map_or_else(|| Lanes::from(residual.as_chunks::<BLOCK>().0[row]), Lanes::splat);
    let Some(Source { plane, vector, units }) = source else {
        for row in 0..BLOCK {
            let sums = narrowed(MIDDLE.saturating_add(residual(row)));
            target[row * width..][..BLOCK].copy_from_slice(&sums[..BLOCK]);
        }
        return;
    };
    let component = |axis: usize| {
        let (value, unit) = (i32::from(vector[axis]), units[axis]);
        // truncated, then rounded away from zero
        (value / unit, value.signum() * ((value.abs() + unit - 1) / unit))
    };
    let ((x1, x2), (y1, y2)) = (component(0), component(1));
    let (x, y) = (x as i32, y as i32);
    let mut blocks = [[0; COEFFICIENTS]; 2];
    let [first, second] = &mut blocks;
    let first = fetch(plane, (x + x1, y + y1), first);
    let second = ((x1, y1) != (x2, y2)).then(|| fetch(plane, (x + x2, y + y2), second));
    for row in 0..BLOCK {
        let mut predicted = first.get(row);
        if let Some(second) = second {
            predicted = (predicted + second.get(row)) >> 1_u32;
        }
        let sums = narrowed(predicted.saturating_add(residual(row)));
        target[row * width..][..BLOCK].copy_from_slice(&sums[..BLOCK]);
    }
}

/// Decodes the blocks of a picture. `past` is `None` only for intra pictures.
pub(super) fn reconstruct(
    headers: &Headers,
    layout: &Layout,
    picture: &Picture,
    past: Option<References<'_>>,
    tokens: &mut Tokens,
) -> Planes {
    let mut planes = past
        .filter(|_| !picture.is_intra)
        .map_or_else(|| empty_planes(layout), |past| past.last.clone());
    let mut starts = read_starts(layout, picture, tokens);
    let references = block_references(layout, picture);
    for plane in &layout.planes {
        predict_dc(plane, &references, &mut starts.dc);
    }
    let quantizers = Quantizers::new(headers, &picture.levels);
    let mut residual = [0; COEFFICIENTS];
    for (number, &block) in layout.blocks.iter().enumerate() {
        if number.is_multiple_of(BLOCKS_AT_ONCE) && interrupt::requested() {
            break;
        }
        let block = block as usize;
        let Some(reference) = references[block] else { continue };
        let index = layout
            .planes
            .iter()
            .rposition(|plane| plane.first <= block)
            .unwrap_or(0);
        let plane = &layout.planes[index];
        let within = block - plane.first;
        let place = (within % plane.columns * BLOCK, within / plane.columns * BLOCK);
        let is_intra = reference == Reference::None;
        let factors = (
            quantizers.get(is_intra, index, 0),
            quantizers.get(is_intra, index, picture.choices[block]),
        );
        let start = (starts.steps[block], starts.dc[block]);
        let same = read_residual(tokens, start, factors, &mut residual);
        let source = match reference {
            Reference::None => None,
            Reference::Last => past.map(|past| &past.last[index]),
            Reference::Golden => past.map(|past| &past.golden[index]),
        };
        // vectors count half samples of luma
        let units = <[usize; 2]>::from(plane.in_macroblock).map(|blocks| if blocks == 1 { 4 } else { 2 });
        let source = source.map(|plane| Source {
            plane,
            vector: picture.vectors[block],
            units,
        });
        put(&mut planes[index], place, source, same, &residual);
    }
    let limit = headers.filter_limits[picture.levels[0]];
    if limit > 0 {
        for (plane, layout) in planes.iter_mut().zip(&layout.planes) {
            filter(plane, layout, &picture.is_coded, limit as i16);
        }
    }
    planes
}

/// Where each block is predicted from, `None` for those that are not coded.
fn block_references(layout: &Layout, picture: &Picture) -> Vec<Option<Reference>> {
    let mut references = vec![None; layout.blocks.len()];
    for plane in &layout.planes {
        let (across, down) = plane.in_macroblock;
        for row in 0..plane.rows {
            for column in 0..plane.columns {
                let block = plane.block_at(column, row);
                if picture.is_coded[block] {
                    let mode = picture.modes[row / down * layout.columns + column / across];
                    references[block] = Some(mode.reference());
                }
            }
        }
    }
    references
}

/// Smooths the edges of all coded blocks, those towards coded blocks on the right and above with these.
fn filter(plane: &mut Plane, layout: &PlaneLayout, is_coded: &[bool], limit: i16) {
    let width = plane.width;
    for row in 0..layout.rows {
        if interrupt::requested() {
            return;
        }
        for column in 0..layout.columns {
            let block = layout.block_at(column, row);
            if !is_coded[block] {
                continue;
            }
            let start = row * BLOCK * width + column * BLOCK;
            if column > 0 {
                filter_between_columns(&mut plane.samples, start, width, limit);
            }
            if row > 0 {
                filter_between_rows(&mut plane.samples, start, width, limit);
            }
            if column + 1 < layout.columns && !is_coded[block + 1] {
                filter_between_columns(&mut plane.samples, start + BLOCK, width, limit);
            }
            if row + 1 < layout.rows && !is_coded[block + layout.columns] {
                filter_between_rows(&mut plane.samples, start + BLOCK * width, width, limit);
            }
        }
    }
}

/// What the samples on both sides of an edge become, by those two before and behind it.
#[inline]
fn smoothed([p1, p0, q0, q1]: [Lanes; 4], limit: i16) -> [Lanes; 2] {
    let difference = q0 - p0;
    let step = (p1 - q1 + difference + difference + difference + Lanes::splat(4)) >> 3_u32;
    // small steps are smoothed away, large ones belong to the picture
    let size = step.abs();
    let size = size.min((Lanes::splat(2 * limit) - size).max(Lanes::ZERO));
    let is_negative = step.simd_lt(Lanes::ZERO);
    let change = (size ^ is_negative) - is_negative;
    [p0 + change, q0 - change]
}

/// Changes the samples along an edge that lies in front of the one at `start`.
fn filter_between_columns(samples: &mut [u8], start: usize, width: usize, limit: i16) {
    let samples = &mut samples[start - BLOCK / 2..];
    let mut rows = [Lanes::ZERO; BLOCK];
    for (row, lanes) in rows.iter_mut().enumerate() {
        *lanes = load(samples, row * width);
    }
    let [_, _, p1, p0, q0, q1, _, _] = Lanes::transpose(rows);
    let [p0, q0] = smoothed([p1, p0, q0, q1], limit);
    let lower = narrowed(p0.interleave_low(q0));
    let upper = narrowed(p0.interleave_high(q0));
    let pairs = lower[..BLOCK]
        .as_chunks::<2>()
        .0
        .iter()
        .chain(upper[..BLOCK].as_chunks::<2>().0);
    for (row, pair) in pairs.enumerate() {
        samples[row * width + BLOCK / 2 - 1..][..2].copy_from_slice(pair);
    }
}

/// The same for an edge below the row from `start` on.
fn filter_between_rows(samples: &mut [u8], start: usize, width: usize, limit: i16) {
    let first = start - 2 * width;
    let around = [0, 1, 2, 3].map(|row| load(samples, first + row * width));
    for (row, values) in smoothed(around, limit).into_iter().enumerate() {
        samples[first + (row + 1) * width..][..BLOCK].copy_from_slice(&narrowed(values)[..BLOCK]);
    }
}
