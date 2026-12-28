//! Forward transforms, the transposes of the steps of the inverse ones in `transform.rs`: those turn and mirror, so their transpose is their
//! inverse but for a factor that is the same for all coefficients.

#![expect(
    clippy::inline_always,
    clippy::many_single_char_names,
    reason = "as in `transform.rs`: the steps only become vector instructions in one loop, and the elements have no better names"
)]

use std::sync::LazyLock;

use crate::encoders::vp9::{
    transform::{COSINES, SINES},
    types::{TransformSize, TransformType},
};

const MAX_SIDE: usize = 32;
const LANES: usize = 8;
const ONE: f32 = 16384.0;

type Lanes = [f32; LANES];

fn cosine(angle: i32) -> f32 {
    let angle = (angle & 127) as usize;
    let value = match angle {
        0..=32 => COSINES[angle],
        33..=64 => -COSINES[64 - angle],
        65..=96 => -COSINES[angle - 64],
        _ => COSINES[128 - angle],
    };
    value as f32 / ONE
}

/// Turns a pair back by an angle.
#[inline(always)]
fn turn<const N: usize>(t: &mut [Lanes; N], a: usize, b: usize, angle: i32) {
    let (c, s) = (cosine(angle), cosine(angle - 32));
    let (x, y) = (t[a], t[b]);
    t[a] = std::array::from_fn(|lane| x[lane] * c + y[lane] * s);
    t[b] = std::array::from_fn(|lane| y[lane] * c - x[lane] * s);
}

#[inline(always)]
fn swap_and_turn<const N: usize>(t: &mut [Lanes; N], a: usize, b: usize, angle: i32) {
    t.swap(a, b);
    turn(t, a, b, angle);
}

#[inline(always)]
fn butterfly<const N: usize>(t: &mut [Lanes; N], a: usize, b: usize, is_flipped: bool) {
    let (a, b) = if is_flipped { (b, a) } else { (a, b) };
    let (x, y) = (t[a], t[b]);
    t[a] = std::array::from_fn(|lane| x[lane] + y[lane]);
    t[b] = std::array::from_fn(|lane| x[lane] - y[lane]);
}

const fn reversed(bits: u32, value: usize) -> usize {
    value.reverse_bits() >> (usize::BITS - bits)
}

/// The steps of `cosine_steps` from the last to the first.
#[inline(always)]
fn cosine_steps<const N: usize>(t: &mut [Lanes; N], log2: usize) {
    let length = 1 << log2;
    let (half, quarter, eighth) = (length / 2, length / 4, length / 8);
    for index in 0..half {
        butterfly(t, index, length - 1 - index, false);
    }
    for index in 0..eighth {
        swap_and_turn(t, length - eighth - 1 - index, half + eighth + index, 16);
    }
    if log2 >= 4 {
        for i in 0..2 * log2 - 6 {
            for j in 0..2 {
                let start = half + quarter * j;
                butterfly(t, start + i, start + quarter - 1 - i, j == 1);
            }
        }
        for i in 0..=usize::from(log2 == 5) {
            for j in 0..2 {
                let offset = i + quarter * j;
                swap_and_turn(
                    t,
                    length + 2 - log2 - offset,
                    half + log2 - 3 + offset,
                    24 + 48 * j as i32,
                );
            }
        }
    }
    if log2 == 5 {
        for i in 0..2 {
            for j in 0..4 {
                let start = half + eighth * j;
                butterfly(t, start + i, start + quarter - 5 - i, j % 2 == 1);
            }
        }
        for i in 0..2 {
            for j in 0..2 {
                let offset = quarter * j + 4 * i;
                swap_and_turn(
                    t,
                    length - 2 - offset,
                    half + 1 + offset,
                    28 - 16 * i as i32 + 56 * j as i32,
                );
            }
        }
    }
    for index in 0..eighth {
        for flip in 0..2 {
            let first = half + 4 * index + 2 * flip;
            butterfly(t, first, first + 1, flip == 1);
        }
    }
    for index in 0..quarter {
        let first = half + index;
        turn(t, first, length - 1 - index, 32 - reversed(5, first) as i32);
    }
}

#[inline(always)]
fn cosine_transform<const N: usize>(t: &mut [Lanes; N]) {
    let bits = N.ilog2();
    for log2 in (2..=bits as usize).rev() {
        cosine_steps(t, log2);
    }
    swap_and_turn(t, 0, 1, 16);
    let mixed = *t;
    for (index, to) in t.iter_mut().enumerate() {
        *to = mixed[reversed(bits, index)];
    }
}

/// Coefficient by row, sample by column. The transform of four samples has its own basis, the larger ones a common one.
fn sine_factor(side: usize, coefficient: usize, sample: usize) -> f32 {
    if side == 4 {
        const BASIS: [[(usize, f32); 4]; 4] = [
            [(0, 1.0), (1, 1.0), (2, 1.0), (3, 1.0)],
            [(2, 1.0), (2, 1.0), (4, 0.0), (2, -1.0)],
            [(3, 1.0), (0, -1.0), (2, -1.0), (1, 1.0)],
            [(1, 1.0), (3, -1.0), (2, 1.0), (0, -1.0)],
        ];
        let (index, sign) = BASIS[coefficient][sample];
        return SINES.get(index).map_or(0.0, |&value| value as f32 / ONE * sign);
    }
    let angle = (2 * sample + 1) as f64 * (2 * coefficient + 1) as f64 * std::f64::consts::PI / (4 * side) as f64;
    angle.sin() as f32
}

fn sine_table<const N: usize>() -> [[f32; N]; N] {
    std::array::from_fn(|coefficient| std::array::from_fn(|sample| sine_factor(N, coefficient, sample)))
}

static SINE_4: LazyLock<[[f32; 4]; 4]> = LazyLock::new(sine_table);
static SINE_8: LazyLock<[[f32; 8]; 8]> = LazyLock::new(sine_table);
static SINE_16: LazyLock<[[f32; 16]; 16]> = LazyLock::new(sine_table);

fn multiply<const N: usize>(t: &mut [Lanes; N], table: &[[f32; N]; N]) {
    let samples = *t;
    for (to, factors) in t.iter_mut().zip(table) {
        let mut sums = [0.0; LANES];
        for (row, &factor) in samples.iter().zip(factors) {
            for (sum, &sample) in sums.iter_mut().zip(row) {
                *sum += sample * factor;
            }
        }
        *to = sums;
    }
}

fn along<const N: usize>(t: &mut [Lanes; N], table: Option<&[[f32; N]; N]>) {
    match table {
        Some(table) => multiply(t, table),
        None => cosine_transform(t),
    }
}

fn run<const N: usize>(
    residual: &[i16],
    stride: usize,
    [on_columns, on_rows]: [Option<&[[f32; N]; N]>; 2],
    factor: f32,
    out: &mut [f32],
) {
    let mut half = [[0.0_f32; N]; N];
    for first in (0..N).step_by(LANES) {
        let lanes = LANES.min(N);
        let mut t = [[0.0; LANES]; N];
        for (to, row) in t.iter_mut().zip(residual.chunks(stride)) {
            for (to, &sample) in to[..lanes].iter_mut().zip(&row[first..][..lanes]) {
                *to = f32::from(sample) * factor;
            }
        }
        along(&mut t, on_columns);
        for (to, row) in half.iter_mut().zip(&t) {
            to[first..][..lanes].copy_from_slice(&row[..lanes]);
        }
    }
    for first in (0..N).step_by(LANES) {
        let lanes = LANES.min(N);
        let mut t = [[0.0; LANES]; N];
        for (lane, row) in half[first..][..lanes].iter().enumerate() {
            for (to, &value) in t.iter_mut().zip(row) {
                to[lane] = value;
            }
        }
        along(&mut t, on_rows);
        for (lane, line) in out[first * N..]
            .as_chunks_mut::<N>()
            .0
            .iter_mut()
            .take(lanes)
            .enumerate()
        {
            for (to, row) in line.iter_mut().zip(&t) {
                *to = row[lane];
            }
        }
    }
}

/// What a squared error of a coefficient is worth in squared errors of samples.
pub const fn energy_factor(size: TransformSize) -> f32 {
    if matches!(size, TransformSize::T32x32) {
        1.0 / 16.0
    } else {
        1.0 / 64.0
    }
}

/// Coefficients of a residual, given with the distance of its rows, as the decoder scales them before it applies its final shift. They are
/// written row by row to the start of `out`.
pub fn forward(size: TransformSize, kind: TransformType, residual: &[i16], stride: usize, out: &mut [f32]) {
    const {
        assert!(TransformSize::T32x32.units() * 4 == MAX_SIDE);
    }
    let (rows, columns) = match kind {
        TransformType::Cosine => (false, false),
        TransformType::SineColumns => (false, true),
        TransformType::SineRows => (true, false),
        TransformType::Sine => (true, true),
    };
    match size {
        TransformSize::T4x4 => {
            let tables = [columns, rows].map(|is_sine| is_sine.then(|| &*SINE_4));
            run::<4>(residual, stride, tables, 4.0, out);
        }
        TransformSize::T8x8 => {
            let tables = [columns, rows].map(|is_sine| is_sine.then(|| &*SINE_8));
            run::<8>(residual, stride, tables, 2.0, out);
        }
        TransformSize::T16x16 => {
            let tables = [columns, rows].map(|is_sine| is_sine.then(|| &*SINE_16));
            run::<16>(residual, stride, tables, 1.0, out);
        }
        TransformSize::T32x32 => run::<32>(residual, stride, [None, None], 0.25, out),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoders::vp9::transform::{Extent, Output, add_to};

    /// Small residuals come back from the inverse transform with an error of the rounding only.
    #[test]
    fn inverse_undoes_forward() {
        use TransformType::{Cosine, Sine, SineColumns, SineRows};
        for size in TransformSize::ALL {
            let side = 4 * size.units();
            for kind in [Cosine, SineColumns, SineRows, Sine] {
                if size == TransformSize::T32x32 && kind != Cosine {
                    continue;
                }
                let residual: Vec<i16> = (0..side * side)
                    .map(|index| (index * index * 31 % 101) as i16 - 50)
                    .collect();
                let mut coefficients = vec![0.0; side * side];
                forward(size, kind, &residual, side, &mut coefficients);
                let mut values: Vec<i32> = coefficients.iter().map(|value| value.round() as i32).collect();
                let mut samples = vec![128_u8; side * side];
                let extent = Extent {
                    rows: side,
                    columns: side,
                };
                let output = Output {
                    samples: &mut samples,
                    stride: side,
                };
                add_to(&mut values, size, kind, extent, output);
                for (&sample, &expected) in samples.iter().zip(&residual) {
                    let difference = i16::from(sample) - 128 - expected;
                    assert!(difference.abs() <= 1, "{size:?} {kind:?}: {sample} {expected}");
                }
                let energy: f64 = residual.iter().map(|&value| f64::from(value).powi(2)).sum();
                let coded: f64 = coefficients.iter().map(|&value| f64::from(value).powi(2)).sum();
                let ratio = coded * f64::from(energy_factor(size)) / energy;
                assert!((ratio - 1.0).abs() < 0.001, "{size:?} {kind:?}: {ratio}");
            }
        }
    }
}
