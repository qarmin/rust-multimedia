//! Prediction from other pictures, VP9 bitstream specification, section 8.5.2.

use super::{
    block::{BlockInfo, BlockSize, Interpolation, Vector},
    header::Size,
    interpolation::{Rows, RowsMut},
    parser::Place,
    picture::{FILTER_BITS, LANES, PlaneBuffer, Planes, Sample, TAPS},
    tables::SUBPEL_FILTERS,
};

/// Samples a filter needs in front of its position.
const TAPS_BEFORE: usize = 3;
/// Positions are in sixteenths of a sample.
const POSITION_BITS: u32 = 4;
const POSITION_MASK: i32 = (1 << POSITION_BITS) - 1;
/// Scales are in this many parts.
const SCALE_BITS: u32 = 14;
const MAX_SIDE: usize = 64;
/// Rows that a block needs from a picture up to twice as large.
const MAX_SCALED_ROWS: usize = 2 * MAX_SIDE + TAPS;
/// How far a vector may point out of the picture besides the block itself, in samples.
const EXTENSION: i32 = 4;

/// A picture to predict from and how much larger it is, horizontally and vertically.
pub(super) struct Source<'a, S> {
    pub(super) planes: &'a Planes<S>,
    scale: Option<[i64; 2]>,
}

/// Steps through a picture in sixteenths of a sample.
#[derive(Clone, Copy)]
struct Walk {
    start: i32,
    step: i32,
}

/// Whether a frame of one size can be predicted from one of another, section 8.5.2.3.
pub(super) const fn is_usable(size: Size, target: Size) -> bool {
    2 * target.width >= size.width
        && 2 * target.height >= size.height
        && target.width <= 16 * size.width
        && target.height <= 16 * size.height
}

impl<'a, S> Source<'a, S> {
    /// `None` if the sizes are too different.
    pub(super) fn new(planes: &'a Planes<S>, size: Size, target: Size) -> Option<Self> {
        let scale = |from: usize, to: usize| ((from as i64) << SCALE_BITS) / to as i64;
        is_usable(size, target).then(|| Self {
            planes,
            scale: (size != target).then(|| [scale(size.width, target.width), scale(size.height, target.height)]),
        })
    }

    fn walk(&self, axis: usize, position: usize, subsampling: usize, vector: i32) -> Walk {
        let Some(scale) = self.scale.map(|scales| scales[axis]) else {
            return Walk {
                start: ((position as i32) << POSITION_BITS) + vector,
                step: 1 << POSITION_BITS,
            };
        };
        let scaled = |value: i64| ((value * scale) >> SCALE_BITS) as i32;
        let base = scaled(position as i64) << POSITION_BITS;
        // the fraction comes from the luma position in chroma planes too
        let fraction = scaled((position as i64) << (POSITION_BITS as usize + subsampling)) & POSITION_MASK;
        Walk {
            start: base + scaled(i64::from(vector)) + fraction,
            step: scaled(1 << POSITION_BITS),
        }
    }
}

/// A block to predict in a plane.
pub(super) struct Target {
    pub(super) plane: usize,
    pub(super) x: usize,
    pub(super) y: usize,
    pub(super) width: usize,
    pub(super) height: usize,
}

/// The block that a prediction belongs to and the picture it is in.
pub(super) struct Surroundings {
    pub(super) place: Place,
    pub(super) size: BlockSize,
    /// In 8x8 units.
    pub(super) columns: usize,
    pub(super) rows: usize,
    pub(super) subsampling: [usize; 2],
}

impl Surroundings {
    /// The vector in sixteenths of a sample of the plane, kept from pointing too far out of the picture.
    fn clamp(&self, vector: Vector) -> [i32; 2] {
        let clamp = |value: i16, position: usize, length: usize, end: usize, subsampling: usize| {
            let before = -((position * 128) as i32) >> subsampling;
            let behind = ((end as i32 - length as i32 - position as i32) * 128) >> subsampling;
            let reach = (EXTENSION + ((length * 8) >> subsampling) as i32) << POSITION_BITS;
            let value = (2 * i32::from(value)) >> subsampling;
            value.min(behind + reach - (1 << POSITION_BITS)).max(before - reach)
        };
        let [x, y] = self.subsampling;
        [
            clamp(vector.column, self.place.column, self.size.columns(), self.columns, x),
            clamp(vector.row, self.place.row, self.size.rows(), self.rows, y),
        ]
    }
}

/// The vector of a part of a block below 8x8. Parts of subsampled planes cover several ones of the luma plane.
pub(super) fn part_vector(info: &BlockInfo, index: usize, part: usize, subsampling: [usize; 2]) -> Vector {
    let vectors = &info.vectors[index];
    let mean = |parts: &[usize]| {
        let half = parts.len() as i32 / 2;
        let divide = |sum: i32| ((if sum < 0 { sum - half } else { sum + half }) / parts.len() as i32) as i16;
        let sum = |component: fn(&Vector) -> i16| {
            divide(parts.iter().map(|&part| i32::from(component(&vectors[part]))).sum())
        };
        Vector {
            row: sum(|vector| vector.row),
            column: sum(|vector| vector.column),
        }
    };
    match subsampling {
        [0, 0] => vectors[part],
        [0, _] => mean(&[part, part + 2]),
        // the lower part takes the wrong ones, as the reference decoder does
        [_, 0] => mean(&[part, part + 1]),
        _ => mean(&[0, 1, 2, 3]),
    }
}

/// Buffers for the steps of a prediction.
pub(super) struct Scratch<S> {
    /// Samples around the block where it lies over an edge.
    source: Vec<S>,
    /// After the horizontal filter.
    rows: Vec<S>,
    result: Vec<S>,
}

impl<S: Sample> Default for Scratch<S> {
    fn default() -> Self {
        let side = MAX_SIDE + TAPS;
        Self {
            source: vec![S::default(); side * side],
            rows: vec![S::default(); MAX_SIDE * MAX_SCALED_ROWS],
            result: vec![S::default(); MAX_SIDE * MAX_SIDE],
        }
    }
}

/// Copies rows of samples and repeats the ones at the edges of the picture outside of it.
fn copy_extended<S: Sample>(plane: &PlaneBuffer<S>, x: i32, y: i32, columns: usize, rows: usize, to: &mut [S]) {
    let last = plane.width as i32 - 1;
    let before = (-x).clamp(0, columns as i32) as usize;
    let inside = (plane.width as i32 - x).clamp(0, columns as i32) as usize;
    for (row, to) in to.chunks_exact_mut(columns).take(rows).enumerate() {
        let from = (y + row as i32).clamp(0, plane.height as i32 - 1) as usize * plane.stride;
        let from = &plane.samples[from..][..plane.width];
        to[..before].fill(from[0]);
        if inside > before {
            let start = (x + before as i32) as usize;
            to[before..inside].copy_from_slice(&from[start..][..inside - before]);
        }
        to[inside.max(before)..].fill(from[last as usize]);
    }
}

impl<S: Sample> Scratch<S> {
    /// Predicts a block whose width is a multiple of `LANES`.
    fn run(
        &mut self,
        plane: &PlaneBuffer<S>,
        walks: [Walk; 2],
        to: &mut RowsMut<'_, S>,
        filters: &[[i16; 8]; 16],
        max: i32,
    ) {
        let (width, height) = (to.width, to.height);
        let [across, down] = walks;
        let (x, y) = (
            (across.start >> POSITION_BITS) - TAPS_BEFORE as i32,
            (down.start >> POSITION_BITS) - TAPS_BEFORE as i32,
        );
        let (columns, rows) = (width + TAPS - 1, height + TAPS - 1);
        let is_inside = x >= 0 && y >= 0 && x as usize + columns <= plane.width && y as usize + rows <= plane.height;
        let (source, stride) = if is_inside {
            (&plane.samples[y as usize * plane.stride + x as usize..], plane.stride)
        } else {
            copy_extended(plane, x, y, columns, rows, &mut self.source);
            (&self.source[..], columns)
        };
        let from = |start: usize| Rows {
            samples: &source[start..],
            stride,
        };
        let fraction = |walk: Walk| (walk.start & POSITION_MASK) as usize;
        let (taps_across, taps_down) = (&filters[fraction(across)], &filters[fraction(down)]);
        match (fraction(across), fraction(down)) {
            (0, 0) => {
                for (from, to) in to.with(from(TAPS_BEFORE * stride + TAPS_BEFORE)) {
                    to.copy_from_slice(from);
                }
            }
            (_, 0) => S::filter(from(TAPS_BEFORE * stride), 1, taps_across, max, to),
            (0, _) => S::filter(from(TAPS_BEFORE), stride, taps_down, max, to),
            _ => {
                let mut between = RowsMut {
                    samples: &mut self.rows,
                    stride: width,
                    width,
                    height: rows,
                };
                S::filter(from(0), 1, taps_across, max, &mut between);
                let between = Rows {
                    samples: &self.rows,
                    stride: width,
                };
                S::filter(between, width, taps_down, max, to);
            }
        }
    }

    /// Predicts from a picture of another size, one sample after the other.
    fn run_scaled(
        &mut self,
        plane: &PlaneBuffer<S>,
        walks: [Walk; 2],
        target: &Target,
        filters: &[[i16; 8]; 16],
        max: i32,
    ) {
        let (width, height) = (target.width, target.height);
        let [across, down] = walks;
        let offset = down.start & POSITION_MASK;
        let rows = ((offset + (height as i32 - 1) * down.step) >> POSITION_BITS) as usize + TAPS;
        let first = (down.start >> POSITION_BITS) - TAPS_BEFORE as i32;
        let apply = |position: i32, sample: &dyn Fn(i32) -> i32| {
            let taps = &filters[(position & POSITION_MASK) as usize];
            let sum: i32 = (0..)
                .zip(taps)
                .map(|(tap, &weight)| sample(tap) * i32::from(weight))
                .sum();
            S::clamped((sum + (1 << (FILTER_BITS - 1))) >> FILTER_BITS, max)
        };
        for (row, to) in self.rows.chunks_exact_mut(width).take(rows).enumerate() {
            let from = (first + row as i32).clamp(0, plane.height as i32 - 1) as usize * plane.stride;
            let from = &plane.samples[from..][..plane.width];
            for (column, to) in to.iter_mut().enumerate() {
                let position = across.start + across.step * column as i32;
                let start = (position >> POSITION_BITS) - TAPS_BEFORE as i32;
                let sample = |tap: i32| from[(start + tap).clamp(0, plane.width as i32 - 1) as usize].into();
                *to = apply(position, &sample);
            }
        }
        let result = &mut self.result[..width * height];
        for (row, to) in result.chunks_exact_mut(width).enumerate() {
            let position = offset + down.step * row as i32;
            let start = (position >> POSITION_BITS) as usize;
            for (column, to) in to.iter_mut().enumerate() {
                *to = apply(position, &|tap| {
                    self.rows[(start + tap as usize) * width + column].into()
                });
            }
        }
    }

    /// Predicts a block, or its mean with what is already there.
    pub(super) fn predict(
        &mut self,
        source: &Source<'_, S>,
        to: &mut PlaneBuffer<S>,
        target: &Target,
        around: &Surroundings,
        vector: Vector,
        interpolation: Interpolation,
        is_second: bool,
        bit_depth: u8,
    ) {
        let [column, row] = around.clamp(vector);
        let walks = [
            source.walk(0, target.x, around.subsampling[0], column),
            source.walk(1, target.y, around.subsampling[1], row),
        ];
        let filters = &SUBPEL_FILTERS[interpolation as usize];
        let max = (1 << bit_depth) - 1;
        let plane = &source.planes[target.plane];
        let mut to = RowsMut {
            samples: &mut to.samples[target.y * to.stride + target.x..],
            stride: to.stride,
            width: target.width,
            height: target.height,
        };
        let stride = if source.scale.is_some() {
            self.run_scaled(plane, walks, target, filters, max);
            target.width
        } else {
            let width = target.width.next_multiple_of(LANES);
            if width == target.width && !is_second {
                return self.run(plane, walks, &mut to, filters, max);
            }
            let mut result = std::mem::take(&mut self.result);
            let mut rows = RowsMut {
                samples: &mut result,
                stride: width,
                width,
                height: target.height,
            };
            self.run(plane, walks, &mut rows, filters, max);
            self.result = result;
            width
        };
        let result = Rows {
            samples: &self.result,
            stride,
        };
        if is_second {
            S::add_mean(result, &mut to);
        } else {
            for (from, to) in to.with(result) {
                to.copy_from_slice(from);
            }
        }
    }
}
