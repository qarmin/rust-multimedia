//! Prediction from a reference picture between its samples, RFC 6386 section 18.

use wide::{i16x8, u8x16};

use super::{
    modes::Vector,
    picture::{LUMA_SIZE, Plane},
    tables::TAPS,
};

/// Samples a filter reads before the first one it produces.
const TAPS_BEFORE: usize = 2;
/// Largest square with the rows and columns its filter needs.
const WINDOW: usize = LUMA_SIZE + TAPS - 1;
/// Samples that are worked on at once.
const LANES: usize = 8;

/// Copies a square from the reference, moved by a vector in eighths of a sample. Samples outside the picture repeat its
/// edge.
pub(super) fn interpolate<const N: usize>(
    target: &mut Plane,
    reference: &Plane,
    filters: &[[i16; TAPS]; 8],
    vector: Vector,
    x: usize,
    y: usize,
) {
    let left = x as i32 + (i32::from(vector.column) >> 3);
    let top = y as i32 + (i32::from(vector.row) >> 3);
    let (fraction_x, fraction_y) = ((vector.column & 7) as usize, (vector.row & 7) as usize);
    let size = N + TAPS - 1;
    let (first_x, first_y) = (left - TAPS_BEFORE as i32, top - TAPS_BEFORE as i32);
    let is_inside = first_x >= 0
        && first_y >= 0
        && first_x as usize + size <= reference.width
        && first_y as usize + size <= reference.height;
    let mut window = [0; WINDOW * WINDOW];
    let (source, stride) = if is_inside {
        (
            &reference.samples[first_y as usize * reference.width + first_x as usize..],
            reference.width,
        )
    } else {
        for (row, line) in window.as_chunks_mut::<WINDOW>().0.iter_mut().take(size).enumerate() {
            let from = (first_y + row as i32).clamp(0, reference.height as i32 - 1) as usize * reference.width;
            for (column, sample) in line.iter_mut().take(size).enumerate() {
                *sample =
                    reference.samples[from + (first_x + column as i32).clamp(0, reference.width as i32 - 1) as usize];
            }
        }
        (window.as_slice(), WINDOW)
    };
    let target_stride = target.width;
    let target = &mut target.samples[y * target_stride + x..];
    let (taps_x, taps_y) = (&filters[fraction_x], &filters[fraction_y]);
    match (fraction_x > 0, fraction_y > 0) {
        (false, false) => {
            for row in 0..N {
                *square_mut::<N>(target, row * target_stride) =
                    *square(source, (row + TAPS_BEFORE) * stride + TAPS_BEFORE);
            }
        }
        (true, false) => {
            let source = &source[TAPS_BEFORE * stride..];
            filter::<N>(source, stride, 1, taps_x, target, target_stride, N);
        }
        (false, true) => filter::<N>(&source[TAPS_BEFORE..], stride, stride, taps_y, target, target_stride, N),
        (true, true) => {
            let mut rows = [0; LUMA_SIZE * WINDOW];
            filter::<N>(source, stride, 1, taps_x, &mut rows, N, size);
            filter::<N>(&rows, N, N, taps_y, target, target_stride, N);
        }
    }
}

#[inline]
fn square<const N: usize>(samples: &[u8], start: usize) -> &[u8; N] {
    samples[start..]
        .first_chunk()
        .expect("the square with what its filter needs is inside")
}

#[inline]
fn square_mut<const N: usize>(samples: &mut [u8], start: usize) -> &mut [u8; N] {
    samples[start..].first_chunk_mut().expect("the square is inside")
}

/// Filters `rows` of `N` samples; `step` is the distance of the samples that a filter weighs.
#[inline]
fn filter<const N: usize>(
    source: &[u8],
    stride: usize,
    step: usize,
    taps: &[i16; TAPS],
    target: &mut [u8],
    target_stride: usize,
    rows: usize,
) {
    if taps[0] == 0 && taps[TAPS - 1] == 0 {
        weigh::<N, { TAPS - 2 }>(
            &source[step..],
            stride,
            step,
            [taps[1], taps[2], taps[3], taps[4]],
            target,
            target_stride,
            rows,
        );
    } else {
        weigh::<N, TAPS>(source, stride, step, *taps, target, target_stride, rows);
    }
}

#[inline]
fn weigh<const N: usize, const COUNT: usize>(
    source: &[u8],
    stride: usize,
    step: usize,
    taps: [i16; COUNT],
    target: &mut [u8],
    target_stride: usize,
    rows: usize,
) {
    /// Samples moved to be around zero keep the sum within 16 bits, as the taps of a filter add up to 128.
    const MIDDLE: i16x8 = i16x8::splat(128);
    const HALF: i16x8 = i16x8::splat(64);
    let taps = taps.map(i16x8::splat);
    for row in 0..rows {
        let source = &source[row * stride..][..(COUNT - 1) * step + N];
        let target = square_mut::<N>(target, row * target_stride);
        let mut start = 0;
        while start < N {
            let mut sum = HALF;
            for index in 0..COUNT {
                sum += (widened::<N>(source, index * step + start) - MIDDLE) * taps[index];
            }
            let sum = (sum >> 7) + MIDDLE;
            let samples = u8x16::narrow_i16x8(sum, sum).to_array();
            let count = LANES.min(N);
            target[start..start + count].copy_from_slice(&samples[..count]);
            start += LANES;
        }
    }
}

/// Eight samples, or the four that a narrow square has.
#[inline]
fn widened<const N: usize>(samples: &[u8], start: usize) -> i16x8 {
    let mut lanes = [0; 2 * LANES];
    if N < LANES {
        lanes[..4].copy_from_slice(&samples[start..start + 4]);
    } else {
        lanes[..LANES].copy_from_slice(&samples[start..start + LANES]);
    }
    i16x8::from_u8x16_low(u8x16::from(lanes))
}
