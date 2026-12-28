//! The loop filter, VP9 bitstream specification, section 8.8, as the decoder applies it.

#![expect(
    clippy::inline_always,
    reason = "the steps only become vector instructions when they end up in one loop"
)]

use wide::i16x8;

use crate::encoders::vp9::{
    picture::{Picture, Plane},
    pixel::{LANES, Pixel},
    types::{BlockSize, TransformSize},
};

pub const MAX_LEVEL: i32 = 63;
const SUPERBLOCK: usize = 8;
/// Samples on one side of an edge that take part.
const REACH: usize = 8;
/// The same for all but the widest filter.
const NEAR: usize = REACH / 2;

/// Sixteen bits are enough for samples of up to 12 bits.
type Lanes = i16x8;
/// All bits set in the lanes where a condition holds.
type Mask = i16x8;
/// Samples across an edge, which lies in the middle.
type Across = [Lanes; 2 * REACH];

const ZERO: Lanes = i16x8::ZERO;

#[derive(Clone, Copy)]
struct Strength {
    limit: i16,
    /// For the difference right at the edge.
    edge_limit: i16,
    /// Above it only the samples right at the edge change.
    variance: i16,
}

impl Strength {
    fn new(level: i16, sharpness: u8, more_bits: u32) -> Self {
        let sharpness = i16::from(sharpness);
        let shift = match sharpness {
            0 => 0,
            1..=4 => 1,
            _ => 2,
        };
        let max = if sharpness > 0 { 9 - sharpness } else { MAX_LEVEL as i16 };
        let limit = (level >> shift).min(max).max(1);
        Self {
            limit: limit << more_bits,
            edge_limit: (2 * (level + 2) + limit) << more_bits,
            variance: (level >> 4) << more_bits,
        }
    }
}

#[inline(always)]
fn distance(a: Lanes, b: Lanes) -> Lanes {
    (a - b).abs()
}

#[inline(always)]
fn is_above(a: Lanes, limit: i16) -> Mask {
    a.simd_gt(Lanes::splat(limit))
}

/// Whether the samples `FROM` to `TO` away from the edge are all like those at the edge.
#[inline(always)]
fn is_even<const FROM: usize, const TO: usize>(s: &Across, limit: i16) -> Mask {
    let mut largest = ZERO;
    for away in FROM..=TO {
        largest = largest
            .max(distance(s[REACH - 1 - away], s[REACH - 1]))
            .max(distance(s[REACH + away], s[REACH]));
    }
    !is_above(largest, limit)
}

/// Replaces the samples of the selected lanes by the mean of those around them, `SIDE` on each side.
#[inline(always)]
fn smooth<const SIDE: usize>(s: &Across, to: &mut Across, is_selected: Mask) {
    let (first, last) = (REACH - 1 - SIDE, REACH + SIDE);
    let bits = (2 * SIDE + 2).ilog2();
    let half = Lanes::splat(1 << (bits - 1));
    // the window around the first changed sample, which reaches over the end
    let mut sum = half;
    for index in 0..=2 * SIDE {
        sum += s[first + (index + 1).saturating_sub(SIDE)];
    }
    for index in first + 1..last {
        // 16 samples of 12 bits just fit without the sign
        let mean = ((sum + s[index]).cast_unsigned() >> bits).cast_signed();
        to[index] = is_selected.bitselect(mean, to[index]);
        let (gone, new) = (index.saturating_sub(SIDE).max(first), (index + SIDE + 1).min(last));
        sum += s[new] - s[gone];
    }
}

/// Changes up to two samples on each side of the selected lanes.
#[inline(always)]
fn sharpen(s: &mut Across, is_selected: Mask, is_varied: Mask, more_bits: u32) {
    let middle = 0x80 << more_bits;
    let (lowest, highest, middle) = (Lanes::splat(-middle), Lanes::splat(middle - 1), Lanes::splat(middle));
    let clamp = |value: Lanes| value.min(highest).max(lowest);
    let add = |value: i16| Lanes::splat(value);
    let [p1, p0, q0, q1] = [REACH - 2, REACH - 1, REACH, REACH + 1].map(|index| s[index] - middle);
    let step = q0 - p0;
    let base = clamp((clamp(p1 - q1) & is_varied) + step + step + step);
    let (first, second) = (clamp(base + add(4)) >> 3, clamp(base + add(3)) >> 3);
    let outer = ((first + add(1)) >> 1) & !is_varied;
    let results = [p1 + outer, p0 + second, q0 - first, q1 - outer];
    for (to, result) in s[REACH - 2..].iter_mut().zip(results) {
        *to = is_selected.bitselect(clamp(result) + middle, *to);
    }
}

/// Filters across an edge and returns how many samples on each side may have changed.
#[inline(always)]
fn filter_edge(s: &mut Across, size: TransformSize, strength: Strength, more_bits: u32) -> usize {
    let [p3, p2, p1, p0, q0, q1, q2, q3] = [4, 5, 6, 7, 8, 9, 10, 11].map(|index| s[index]);
    let next_to_edge = distance(p1, p0).max(distance(q1, q0));
    let largest = next_to_edge
        .max(distance(p3, p2))
        .max(distance(p2, p1))
        .max(distance(q2, q1))
        .max(distance(q3, q2));
    let step = distance(p0, q0);
    let step = step + step + (distance(p1, q1) >> 1);
    let is_filtered = !(is_above(largest, strength.limit) | is_above(step, strength.edge_limit));
    if is_filtered.none() {
        return 0;
    }
    let is_varied = is_above(next_to_edge, strength.variance);
    let unit = 1 << more_bits;
    let is_flat = if size >= TransformSize::T8x8 {
        is_filtered & is_even::<1, 3>(s, unit)
    } else {
        ZERO
    };
    if is_flat.none() {
        sharpen(s, is_filtered, is_varied, more_bits);
        return 2;
    }
    let is_wide = if size >= TransformSize::T16x16 {
        is_flat & is_even::<4, 7>(s, unit)
    } else {
        ZERO
    };
    let before = *s;
    sharpen(s, is_filtered & !is_flat, is_varied, more_bits);
    smooth::<3>(&before, s, is_flat);
    if is_wide.none() {
        return 3;
    }
    smooth::<7>(&before, s, is_wide);
    7
}

/// `COUNT` neighbouring rows from `start` on.
#[inline(always)]
fn load<S: Pixel, const COUNT: usize>(samples: &[S], start: usize, stride: usize) -> [Lanes; COUNT] {
    let samples = &samples[start..][..(COUNT - 1) * stride + LANES];
    let mut rows = [ZERO; COUNT];
    for (row, to) in rows.iter_mut().enumerate() {
        if let Some(from) = samples[row * stride..].first_chunk() {
            *to = S::widened(from);
        }
    }
    rows
}

#[inline(always)]
fn save<S: Pixel>(rows: &[Lanes], samples: &mut [S], start: usize, stride: usize) {
    let samples = &mut samples[start..][..(rows.len() - 1) * stride + LANES];
    for (row, &lanes) in rows.iter().enumerate() {
        if let Some(to) = samples[row * stride..].first_chunk_mut() {
            *to = S::narrowed(lanes);
        }
    }
}

#[inline(always)]
fn transposed(s: &Across, from: usize) -> [Lanes; LANES] {
    i16x8::transpose(std::array::from_fn(|index| s[from + index]))
}

/// The samples nearest to the edge at their places, without those further away.
#[inline(always)]
fn near_edge(near: [Lanes; 2 * NEAR]) -> Across {
    let mut s = [ZERO; 2 * REACH];
    s[NEAR..REACH + NEAR].copy_from_slice(&near);
    s
}

/// Filters the samples along an edge in front of the sample at `position`. Those that lie out of the picture change
/// too, which nobody sees. All but `T16x16` need only the nearest samples.
fn filter_between_columns<S: Pixel>(plane: &mut Plane<S>, position: usize, size: TransformSize, strength: Strength) {
    let (samples, stride) = (&mut plane.samples[..], plane.stride);
    let mut s = if size >= TransformSize::T16x16 {
        let left = i16x8::transpose(load(samples, position - REACH, stride));
        let right = i16x8::transpose(load(samples, position, stride));
        std::array::from_fn(|index| {
            if index < REACH {
                left[index]
            } else {
                right[index - REACH]
            }
        })
    } else {
        near_edge(i16x8::transpose(load(samples, position - NEAR, stride)))
    };
    match filter_edge(&mut s, size, strength, S::MORE_BITS) {
        0 => {}
        1..=NEAR => save(&transposed(&s, NEAR), samples, position - NEAR, stride),
        _ => {
            save(&transposed(&s, 0), samples, position - REACH, stride);
            save(&transposed(&s, REACH), samples, position, stride);
        }
    }
}

/// The same for an edge that lies above the sample at `position`.
fn filter_between_rows<S: Pixel>(plane: &mut Plane<S>, position: usize, size: TransformSize, strength: Strength) {
    let (samples, stride) = (&mut plane.samples[..], plane.stride);
    let mut s = if size >= TransformSize::T16x16 {
        load(samples, position - REACH * stride, stride)
    } else {
        near_edge(load(samples, position - NEAR * stride, stride))
    };
    match filter_edge(&mut s, size, strength, S::MORE_BITS) {
        0 => {}
        2 => save(&s[REACH - 2..REACH + 2], samples, position - 2 * stride, stride),
        3 => save(&s[REACH - 3..REACH + 3], samples, position - 3 * stride, stride),
        _ => save(&s[REACH - 7..REACH + 7], samples, position - 7 * stride, stride),
    }
}

/// What the filter needs to know about an 8x8 unit, by luma and chroma where it differs.
#[derive(Clone, Copy)]
struct Unit {
    transforms: [TransformSize; 2],
    /// By luma or chroma and direction: a multiple of 4 samples is an edge if it has none of these bits.
    inside: [[u8; 2]; 2],
}

/// How a block was coded, as far as the filter cares.
#[derive(Clone, Copy)]
pub struct BlockFacts {
    pub size: BlockSize,
    pub transform: TransformSize,
    pub has_residual: bool,
}

const SUBSAMPLING: usize = 1;

impl Unit {
    fn new(block: BlockFacts) -> Self {
        let transforms = [block.transform, block.size.chroma_transform(block.transform)];
        let inside = [0, 1].map(|plane| {
            [0, 1].map(|direction| {
                let subsampling = if plane == 0 { 0 } else { SUBSAMPLING };
                // chroma has nothing smaller than 8x8 samples of luma on each side
                let size = if subsampling == 1 {
                    block.size.max(BlockSize::B16x16)
                } else {
                    block.size
                };
                let side = if direction == 0 { size.columns() } else { size.rows() };
                let distance = if block.has_residual {
                    transforms[plane].units()
                } else {
                    (2 * side) >> subsampling
                };
                distance as u8 - 1
            })
        });
        Self { transforms, inside }
    }
}

/// Steps of the search for the level of the filter.
const LEVEL_STEPS: [i32; 3] = [6, 3, 1];

/// The picture after the filter whose level brings it closest to the source, looked for around a guess, with that level.
pub fn best_filtered<S: Pixel>(
    blocks: &[BlockFacts],
    columns: usize,
    guess: u8,
    picture: &Picture<S>,
    source: &Picture<S>,
) -> (u8, Picture<S>) {
    let filtered = |level: u8| {
        let mut picture = picture.clone();
        FrameFilter::new(blocks, columns, level, S::MORE_BITS).run(&mut picture);
        (picture.squared_error(source), level, picture)
    };
    let mut best = filtered(guess);
    let mut tried = [false; MAX_LEVEL as usize + 1];
    tried[usize::from(guess)] = true;
    for step in LEVEL_STEPS {
        for direction in [-step, step] {
            loop {
                let next = (i32::from(best.1) + direction).clamp(0, MAX_LEVEL);
                if std::mem::replace(&mut tried[next as usize], true) {
                    break;
                }
                let candidate = filtered(next as u8);
                if candidate.0 >= best.0 {
                    break;
                }
                best = candidate;
            }
        }
    }
    (best.1, best.2)
}

/// Everything the filter knows about a frame.
pub struct FrameFilter {
    /// In 8x8 units.
    columns: usize,
    rows: usize,
    units: Vec<Unit>,
    level: u8,
    strength: Strength,
}

impl FrameFilter {
    pub fn new(blocks: &[BlockFacts], columns: usize, level: u8, more_bits: u32) -> Self {
        Self {
            columns,
            rows: blocks.len() / columns,
            units: blocks.iter().map(|&block| Unit::new(block)).collect(),
            level,
            strength: Strength::new(i16::from(level), 0, more_bits),
        }
    }

    pub fn run<S: Pixel>(&self, picture: &mut Picture<S>) {
        if self.level == 0 {
            return;
        }
        for row in (0..self.rows).step_by(SUPERBLOCK) {
            for column in (0..self.columns).step_by(SUPERBLOCK) {
                for (index, plane) in picture.planes.iter_mut().enumerate() {
                    self.filter_between_columns(plane, index > 0, [column, row]);
                    self.filter_between_rows(plane, index > 0, [column, row]);
                }
            }
        }
    }

    const fn plane_subsampling(is_chroma: bool) -> [usize; 2] {
        if is_chroma { [SUBSAMPLING; 2] } else { [0, 0] }
    }

    fn filter_between_columns<S: Pixel>(&self, plane: &mut Plane<S>, is_chroma: bool, start: [usize; 2]) {
        let [x_shift, y_shift] = Self::plane_subsampling(is_chroma);
        for row in (start[1]..self.rows.min(start[1] + SUPERBLOCK)).step_by(1 << y_shift) {
            let line = ((row * 8) >> y_shift) * plane.stride;
            for column in (start[0]..self.columns.min(start[0] + SUPERBLOCK)).step_by(1 << x_shift) {
                let unit = &self.units[row * self.columns + column];
                let first = ((column - start[0]) * 2) >> x_shift;
                for edge in first..first + 2 {
                    let x = ((start[0] * 8) >> x_shift) + 4 * edge;
                    if x == 0 || edge as u8 & unit.inside[usize::from(is_chroma)][0] != 0 {
                        continue;
                    }
                    // the second edge of the last chroma unit may already lie outside
                    if x << x_shift >= self.columns * 8 {
                        continue;
                    }
                    let is_last = x_shift == 1 && (x << x_shift) / 8 == self.columns - 1;
                    let size = filter_size(unit.transforms[usize::from(is_chroma)], edge, is_last);
                    let strength = self.strength;
                    filter_between_columns(plane, line + x, size, strength);
                }
            }
        }
    }

    fn filter_between_rows<S: Pixel>(&self, plane: &mut Plane<S>, is_chroma: bool, start: [usize; 2]) {
        let [x_shift, y_shift] = Self::plane_subsampling(is_chroma);
        for edge in 0..(2 * SUPERBLOCK) >> y_shift {
            let y = ((start[1] * 8) >> y_shift) + 4 * edge;
            if y == 0 {
                continue;
            }
            let luma_row = (y << y_shift) / 8;
            if luma_row >= self.rows {
                break;
            }
            let is_last = y_shift == 1 && luma_row == self.rows - 1;
            let units = &self.units[(luma_row >> y_shift << y_shift) * self.columns..][..self.columns];
            for column in (start[0]..self.columns.min(start[0] + SUPERBLOCK)).step_by(1 << x_shift) {
                let unit = &units[column];
                if edge as u8 & unit.inside[usize::from(is_chroma)][1] != 0 {
                    continue;
                }
                // rows inside of chroma blocks that lie half out of the picture
                if x_shift == 1 && edge % 2 == 1 && column == self.columns - 1 {
                    continue;
                }
                let size = filter_size(unit.transforms[usize::from(is_chroma)], edge, is_last);
                let strength = self.strength;
                let position = y * plane.stride + ((column * 8) >> x_shift);
                filter_between_rows(plane, position, size, strength);
            }
        }
    }
}

/// How far the filter of an edge reaches, as the size of a transform.
const fn filter_size(transform: TransformSize, edge: usize, is_last: bool) -> TransformSize {
    match transform {
        TransformSize::T4x4 if !edge.is_multiple_of(8) => TransformSize::T4x4,
        TransformSize::T4x4 | TransformSize::T8x8 => TransformSize::T8x8,
        _ if is_last => TransformSize::T8x8,
        _ => TransformSize::T16x16,
    }
}
