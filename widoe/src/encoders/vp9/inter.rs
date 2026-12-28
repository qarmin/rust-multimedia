//! Prediction from the frame before with the regular 8 tap filter, as the decoder does it (specification section 8.5.2).

#![allow(
    clippy::inline_always,
    clippy::allow_attributes,
    reason = "only code that is inlined into a function with target features is compiled for them"
)]

use crate::encoders::vp9::{
    picture::ReferencePlane,
    pixel::Pixel,
    tables::FILTERS,
    types::{BlockSize, Interpolation, Vector},
};

pub const TAPS: usize = 8;
const TAPS_BEFORE: usize = 3;
pub const POSITION_BITS: u32 = 4;
const POSITION_MASK: i32 = (1 << POSITION_BITS) - 1;
pub const FILTER_BITS: u32 = 7;
/// How far a vector may point out of the picture besides the block itself, in samples.
const EXTENSION: i32 = 4;
const MAX_SIDE: usize = 64;

/// Where a block is and how big the picture is, in 8x8 units, for the limits of its vector.
pub struct Surroundings {
    pub column: usize,
    pub row: usize,
    pub size: BlockSize,
    pub columns: usize,
    pub rows: usize,
}

impl Surroundings {
    /// The vector in sixteenths of a sample of a plane, `[x, y]`, kept from pointing too far out of the picture.
    pub fn clamp(&self, vector: Vector, subsampling: usize) -> [i32; 2] {
        let clamp = |value: i16, position: usize, length: usize, end: usize| {
            let before = -((position * 128) as i32) >> subsampling;
            let behind = ((end as i32 - length as i32 - position as i32) * 128) >> subsampling;
            let reach = (EXTENSION + ((length * 8) >> subsampling) as i32) << POSITION_BITS;
            let value = (2 * i32::from(value)) >> subsampling;
            value.min(behind + reach - (1 << POSITION_BITS)).max(before - reach)
        };
        [
            clamp(vector.column, self.column, self.size.columns(), self.columns),
            clamp(vector.row, self.row, self.size.rows(), self.rows),
        ]
    }
}

/// Applies the taps to `W` samples of every row; the samples of neighbouring taps lie `step` apart.
#[inline(always)]
fn filter_columns<S: Pixel, const W: usize>(
    (from, from_stride): (&[S], usize),
    step: usize,
    taps: &[i16; TAPS],
    height: usize,
    (out, out_stride): (&mut [S], usize),
) {
    for (row, to) in out.chunks_mut(out_stride).take(height).enumerate() {
        let line = |index: usize| from[row * from_stride + index * step..].first_chunk::<W>();
        let lines = std::array::from_fn(|index| line(index).expect("a whole row"));
        S::filtered(lines, taps, to.first_chunk_mut().expect("a whole row"));
    }
}

#[inline(always)]
fn filter_any<S: Pixel>(
    from: (&[S], usize),
    step: usize,
    taps: &[i16; TAPS],
    (width, height): (usize, usize),
    (out, out_stride): (&mut [S], usize),
) {
    let mut column = 0;
    while column < width {
        let from = (&from.0[column..], from.1);
        let out = (&mut out[column..], out_stride);
        match width - column {
            16.. => {
                filter_columns::<S, 16>(from, step, taps, height, out);
                column += 16;
            }
            8.. => {
                filter_columns::<S, 8>(from, step, taps, height, out);
                column += 8;
            }
            _ => {
                filter_columns::<S, 4>(from, step, taps, height, out);
                column += 4;
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn filter_avx2<S: Pixel>(
    from: (&[S], usize),
    step: usize,
    taps: &[i16; TAPS],
    size: (usize, usize),
    out: (&mut [S], usize),
) {
    filter_any(from, step, taps, size, out);
}

fn filter<S: Pixel>(
    from: (&[S], usize),
    step: usize,
    taps: &[i16; TAPS],
    size: (usize, usize),
    out: (&mut [S], usize),
) {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: the processor has AVX2
        unsafe { filter_avx2(from, step, taps, size, out) };
        return;
    }
    filter_any(from, step, taps, size, out);
}

/// Predicts the block at (`x`, `y`) of a plane from `reference` moved by `vector` (sixteenths of a sample, clamped as in `Surroundings`).
/// Its sides are multiples of four.
pub fn predict<S: Pixel>(
    reference: &ReferencePlane<S>,
    (x, y): (usize, usize),
    (width, height): (usize, usize),
    vector: [i32; 2],
    interpolation: Interpolation,
    (out, out_stride): (&mut [S], usize),
) {
    let start = [
        ((x as i32) << POSITION_BITS) + vector[0],
        ((y as i32) << POSITION_BITS) + vector[1],
    ];
    let parts = start.map(|position| (position & POSITION_MASK) as usize);
    let (first_x, first_y) = (start[0] >> POSITION_BITS, start[1] >> POSITION_BITS);
    let stride = reference.stride;
    let before = TAPS_BEFORE as i32;
    let filters = &FILTERS[interpolation as usize];
    match parts {
        [0, 0] => {
            let rows = reference.from(first_x, first_y).chunks(stride);
            for (to, from) in out.chunks_mut(out_stride).zip(rows).take(height) {
                to[..width].copy_from_slice(&from[..width]);
            }
        }
        [across, 0] => {
            let from = (reference.from(first_x - before, first_y), stride);
            filter(from, 1, &filters[across], (width, height), (out, out_stride));
        }
        [0, down] => {
            let from = (reference.from(first_x, first_y - before), stride);
            filter(from, stride, &filters[down], (width, height), (out, out_stride));
        }
        [across, down] => {
            let mut between = [S::default(); MAX_SIDE * (MAX_SIDE + TAPS)];
            let from = (reference.from(first_x - before, first_y - before), stride);
            filter(
                from,
                1,
                &filters[across],
                (width, height + TAPS - 1),
                (&mut between, MAX_SIDE),
            );
            filter(
                (&between, MAX_SIDE),
                MAX_SIDE,
                &filters[down],
                (width, height),
                (out, out_stride),
            );
        }
    }
}
