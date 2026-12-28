//! What happens to a residual between its coefficients and the picture, ITU-T H.265 clauses 8.6.2 and 8.6.5 to 8.6.7.

use crate::decoders::{
    common::with_avx2,
    hevc::{
        format::{Format, Level, Sample},
        transform::Precision,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Horizontal,
    Vertical,
}

/// Turns a block of 4x4 by half a circle, for `transform_skip_rotation_enabled_flag`.
pub fn rotate<L: Level>(block: &mut [L]) {
    block[..16].reverse();
}

/// The residual of a block without a transform.
pub fn scale_skipped<L: Level>(block: &mut [L], log2_side: usize, precision: Precision) {
    let down = precision.final_shift();
    let up = if precision.is_extended { (down - 2).min(5) } else { 5 } + log2_side as u32;
    for value in &mut block[..1 << (2 * log2_side)] {
        let scaled = i64::from(value.get()) << up;
        *value = L::saturate((scaled + (1 << (down - 1))) >> down);
    }
}

/// Every value counts from the one before it.
pub fn accumulate<L: Level>(block: &mut [L], log2_side: usize, direction: Direction) {
    let side = 1 << log2_side;
    let distance = match direction {
        Direction::Horizontal => 1,
        Direction::Vertical => side,
    };
    for index in distance..side * side {
        if direction == Direction::Vertical || index % side > 0 {
            block[index] = L::saturate(i64::from(block[index].get()) + i64::from(block[index - distance].get()));
        }
    }
}

/// Predicts the residual of a chroma plane from the one of luma, formula 8-324.
pub fn add_scaled<L: Level>(block: &mut [L], luma: &[L], scale: i32, [luma_depth, chroma_depth]: [u32; 2]) {
    for (value, luma) in block.iter_mut().zip(luma) {
        let luma = (i64::from(luma.get()) << chroma_depth) >> luma_depth;
        *value = L::saturate(i64::from(value.get()) + ((i64::from(scale) * luma) >> 3));
    }
}

/// Adds a square residual to the samples of the prediction.
pub fn add_to<F: Format>(
    samples: &mut [F::Sample],
    stride: usize,
    residual: &[F::Level],
    log2_side: usize,
    highest: i32,
) {
    with_avx2!(add::<F: Format>(
        samples: &mut [F::Sample],
        stride: usize,
        residual: &[F::Level],
        log2_side: usize,
        highest: i32,
    ));
}

#[inline(always)]
fn add<F: Format>(samples: &mut [F::Sample], stride: usize, residual: &[F::Level], log2_side: usize, highest: i32) {
    match log2_side {
        2 => add_rows::<_, _, 4>(samples, stride, residual, highest),
        3 => add_rows::<_, _, 8>(samples, stride, residual, highest),
        4 => add_rows::<_, _, 16>(samples, stride, residual, highest),
        _ => add_rows::<_, _, 32>(samples, stride, residual, highest),
    }
}

#[inline(always)]
fn add_rows<S: Sample, L: Level, const SIDE: usize>(samples: &mut [S], stride: usize, residual: &[L], highest: i32) {
    let highest = L::new(highest);
    for (row, residual) in samples
        .chunks_mut(stride)
        .zip(residual.as_chunks::<SIDE>().0)
        .take(SIDE)
    {
        let row: &mut [S; SIDE] = row.first_chunk_mut().expect("a whole row");
        for (sample, &residual) in row.iter_mut().zip(residual) {
            *sample = S::new(L::new(sample.get()).plus(residual).limited(highest).get());
        }
    }
}
