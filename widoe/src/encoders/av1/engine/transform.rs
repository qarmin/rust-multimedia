//! The transforms: forward ones in floating point, inverse ones to the bit as in the specification (section 7.13).

#![allow(
    clippy::inline_always,
    clippy::allow_attributes,
    reason = "only code that is inlined into a function with target features is compiled for them"
)]

use std::{f64::consts::PI, num::NonZeroUsize, sync::LazyLock};

use super::{
    itx_1d,
    lanes::{self, Lanes as Numbers},
    pixel::Pixel,
    shape::{MAX_CODED, Shape},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Dct,
    Adst,
    Flipped,
    Identity,
}

/// What is done along the columns and along the rows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TransformType(pub Kind, pub Kind);

impl TransformType {
    pub const DCT: Self = Self(Kind::Dct, Kind::Dct);
    pub const IDENTITY: Self = Self(Kind::Identity, Kind::Identity);

    pub fn exists(self, shape: Shape) -> bool {
        self == Self::DCT || shape.larger() < 3 || self == Self::IDENTITY && shape.larger() == 3
    }
}

const MAX_SIDE: usize = 64;
const LANES: usize = 8;
type Lanes = [f32; LANES];

/// Squared differences of coefficients over those of samples, by the class of the shape.
const GAINS: [f32; 5] = [8.0, 8.0, 8.0, 4.0, 2.0];

pub fn gain(shape: Shape) -> f32 {
    GAINS[shape.class()]
}

/// Factors of the odd coefficients of a cosine transform of twice as many samples, by coefficient and sample.
struct Odd<const N: usize>([[f32; N]; N]);

impl<const N: usize> Odd<N> {
    fn new() -> Self {
        Self(std::array::from_fn(|coefficient| {
            std::array::from_fn(|sample| {
                let angle = (2 * sample + 1) as f64 * (2 * coefficient + 1) as f64 * PI / (4 * N) as f64;
                angle.cos() as f32
            })
        }))
    }
}

static ODD_2: LazyLock<Odd<2>> = LazyLock::new(Odd::new);
static ODD_4: LazyLock<Odd<4>> = LazyLock::new(Odd::new);
static ODD_8: LazyLock<Odd<8>> = LazyLock::new(Odd::new);
static ODD_16: LazyLock<Odd<16>> = LazyLock::new(Odd::new);
static ODD_32: LazyLock<Odd<32>> = LazyLock::new(Odd::new);

/// The even half of a cosine transform is one of half the length of the sums of mirrored samples, the odd half a product with the differences.
#[inline(always)]
fn halve<const N: usize>(samples: &mut [Lanes], odd: &Odd<N>, coded: usize) {
    let mut differences = [[0.0; LANES]; N];
    for (index, difference) in differences.iter_mut().enumerate() {
        let (a, b) = (samples[index], samples[2 * N - 1 - index]);
        *difference = std::array::from_fn(|lane| a[lane] - b[lane]);
        samples[index] = std::array::from_fn(|lane| a[lane] + b[lane]);
    }
    for (row, to) in odd.0.iter().zip(&mut samples[N..]).take(coded) {
        *to = product(&differences, row);
    }
}

#[inline(always)]
fn product<const N: usize>(samples: &[Lanes; N], factors: &[f32; N]) -> Lanes {
    let mut sums = [0.0; LANES];
    for (row, &factor) in samples.iter().zip(factors) {
        for (sum, &sample) in sums.iter_mut().zip(row) {
            *sum += sample * factor;
        }
    }
    sums
}

/// The first `coded` coefficients of the cosine transform; the odd ones end up behind the even ones at every stage, in `mixed_place`.
#[inline(always)]
fn cosine(samples: &mut [Lanes], coded: usize) {
    let length = samples.len();
    if length > 32 {
        halve(samples, &ODD_32, coded / 2);
    }
    if length > 16 {
        halve(samples, &ODD_16, 16);
    }
    if length > 8 {
        halve(samples, &ODD_8, 8);
    }
    if length > 4 {
        halve(samples, &ODD_4, 4);
    }
    halve(samples, &ODD_2, 2);
    let (a, b) = (samples[0], samples[1]);
    samples[0] = std::array::from_fn(|lane| (a[lane] + b[lane]) * std::f32::consts::FRAC_1_SQRT_2);
    samples[1] = std::array::from_fn(|lane| (a[lane] - b[lane]) * std::f32::consts::FRAC_1_SQRT_2);
}

/// Where `cosine` leaves a coefficient.
const fn mixed_place(length: usize, coefficient: usize) -> usize {
    if coefficient == 0 {
        return 0;
    }
    let level = coefficient.trailing_zeros();
    (length >> (level + 1)) + (coefficient >> (level + 1))
}

const UNIT: i32 = 1 << 12;

/// The rows of the inverse sine transform, which are the factors of the forward one.
fn sine_table<const N: usize>() -> [[f32; N]; N] {
    let size = N.trailing_zeros() - 2;
    std::array::from_fn(|coefficient| {
        let mut lines = [Numbers::default(); N];
        lines[coefficient] = Numbers([UNIT; lanes::LANES]);
        inverse_lines(Kind::Adst, size as u8, &mut lines, (i32::MIN / 2, i32::MAX / 2));
        let values = lines.map(|line| line.0[0]);
        let norm = (values.iter().map(|&value| f64::from(value).powi(2)).sum::<f64>() * 2.0 / N as f64).sqrt();
        values.map(|value| (f64::from(value) / norm) as f32)
    })
}

static SINE_4: LazyLock<[[f32; 4]; 4]> = LazyLock::new(sine_table);
static SINE_8: LazyLock<[[f32; 8]; 8]> = LazyLock::new(sine_table);
static SINE_16: LazyLock<[[f32; 16]; 16]> = LazyLock::new(sine_table);

fn sine<const N: usize>(samples: &mut [Lanes], table: &[[f32; N]; N]) {
    let Some(samples) = samples.first_chunk_mut::<N>() else {
        return;
    };
    let from = *samples;
    for (to, factors) in samples.iter_mut().zip(table) {
        *to = product(&from, factors);
    }
}

/// Copies the lanes that are used, mostly all of them.
#[inline(always)]
fn put_lanes(to: &mut [f32], from: &Lanes, count: usize) {
    if let Some(to) = to.first_chunk_mut().filter(|_| count == LANES) {
        *to = *from;
    } else {
        for (to, &from) in to.iter_mut().zip(from).take(count) {
            *to = from;
        }
    }
}

/// Transforms the lines in all lanes. The squares of a line grow by half its length.
#[inline(always)]
fn forward_lines(kind: Kind, samples: &mut [Lanes], coded: usize) {
    let length = samples.len();
    match kind {
        Kind::Dct => cosine(samples, coded),
        Kind::Adst | Kind::Flipped => {
            if kind == Kind::Flipped {
                samples.reverse();
            }
            match length {
                4 => sine(samples, &SINE_4),
                8 => sine(samples, &SINE_8),
                _ => sine(samples, &SINE_16),
            }
        }
        Kind::Identity => {
            let factor = (length as f32 / 2.0).sqrt();
            samples.as_flattened_mut().iter_mut().for_each(|value| *value *= factor);
        }
    }
}

/// Coefficients of a residual, given with the distance of its rows, as the decoder scales them. They are written column by column.
#[inline(always)]
fn forward_within<const SIDE: usize>(
    shape: Shape,
    kind: TransformType,
    (residual, stride): (&[i16], usize),
    out: &mut [f32],
) {
    let (width, height) = (shape.width(), shape.height());
    let (coded_width, coded_height) = shape.coded();
    let factor = gain(shape) * 2.0 / ((width * height) as f32).sqrt();
    let mut half = [[0.0_f32; SIDE]; SIDE];
    let place = |kind: Kind, length: usize, coefficient: usize| {
        if kind == Kind::Dct {
            mixed_place(length, coefficient)
        } else {
            coefficient
        }
    };
    for first in (0..width).step_by(LANES) {
        let lanes = LANES.min(width);
        let mut lines = [[0.0; LANES]; SIDE];
        for (to, row) in lines[..height].iter_mut().zip(residual.chunks(stride)) {
            for (to, &sample) in to[..lanes].iter_mut().zip(&row[first..first + lanes]) {
                *to = f32::from(sample) * factor;
            }
        }
        forward_lines(kind.0, &mut lines[..height], coded_height);
        for (index, to) in half[..coded_height].iter_mut().enumerate() {
            put_lanes(&mut to[first..], &lines[place(kind.0, height, index)], lanes);
        }
    }
    // the squares of the samples have grown by a quarter of the area and those of the factor
    for first in (0..coded_height).step_by(LANES) {
        let lanes = LANES.min(coded_height);
        let mut lines = [[0.0; LANES]; SIDE];
        for (lane, row) in half[first..first + lanes].iter().enumerate() {
            for (to, &value) in lines[..width].iter_mut().zip(row) {
                to[lane] = value;
            }
        }
        forward_lines(kind.1, &mut lines[..width], coded_width);
        for (index, column) in out.chunks_exact_mut(coded_height).take(coded_width).enumerate() {
            put_lanes(&mut column[first..], &lines[place(kind.1, width, index)], lanes);
        }
    }
}

#[inline(always)]
fn forward_any(shape: Shape, kind: TransformType, residual: (&[i16], usize), out: &mut [f32]) {
    match shape.larger() {
        0 | 1 => forward_within::<8>(shape, kind, residual, out),
        2 => forward_within::<16>(shape, kind, residual, out),
        _ => forward_within::<MAX_SIDE>(shape, kind, residual, out),
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
fn forward_avx2(shape: Shape, kind: TransformType, residual: (&[i16], usize), out: &mut [f32]) {
    forward_any(shape, kind, residual, out);
}

pub fn forward(shape: Shape, kind: TransformType, residual: (&[i16], usize), out: &mut [f32]) {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
        // SAFETY: the processor has both
        unsafe { forward_avx2(shape, kind, residual, out) };
        return;
    }
    forward_any(shape, kind, residual, out);
}

const LOW: i32 = i16::MIN as i32;
const HIGH: i32 = i16::MAX as i32;
const FINAL_SHIFT: i32 = 4;

fn first<const N: usize>(lines: &mut [Numbers]) -> &mut [Numbers; N] {
    lines.first_chunk_mut().expect("as many numbers as the transform has")
}

#[inline(always)]
fn inverse_any(kind: Kind, size: u8, lines: &mut [Numbers], (low, high): (i32, i32)) {
    let step = NonZeroUsize::MIN;
    match (kind, size) {
        (Kind::Dct, 0) => itx_1d::inv_dct4_1d(first::<4>(lines), step, low, high),
        (Kind::Dct, 1) => itx_1d::inv_dct8_1d(first::<8>(lines), step, low, high),
        (Kind::Dct, 2) => itx_1d::inv_dct16_1d(first::<16>(lines), step, low, high),
        (Kind::Dct, 3) => itx_1d::inv_dct32_1d(first::<32>(lines), step, low, high),
        (Kind::Dct, _) => itx_1d::inv_dct64_1d(first::<64>(lines), step, low, high),
        (Kind::Adst, 0) => itx_1d::inv_adst4_1d(first::<4>(lines), step, low, high),
        (Kind::Adst, 1) => itx_1d::inv_adst8_1d(first::<8>(lines), step, low, high),
        (Kind::Adst, _) => itx_1d::inv_adst16_1d(first::<16>(lines), step, low, high),
        (Kind::Flipped, 0) => itx_1d::inv_flipadst4_1d(first::<4>(lines), step, low, high),
        (Kind::Flipped, 1) => itx_1d::inv_flipadst8_1d(first::<8>(lines), step, low, high),
        (Kind::Flipped, _) => itx_1d::inv_flipadst16_1d(first::<16>(lines), step, low, high),
        (Kind::Identity, 0) => itx_1d::inv_identity4_1d(first::<4>(lines), step, low, high),
        (Kind::Identity, 1) => itx_1d::inv_identity8_1d(first::<8>(lines), step, low, high),
        (Kind::Identity, 2) => itx_1d::inv_identity16_1d(first::<16>(lines), step, low, high),
        (Kind::Identity, _) => itx_1d::inv_identity32_1d(first::<32>(lines), step, low, high),
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn inverse_avx2(kind: Kind, size: u8, lines: &mut [Numbers], bounds: (i32, i32)) {
    inverse_any(kind, size, lines, bounds);
}

/// The inverse transform of all lines; `size` is the logarithm of a quarter of their length.
fn inverse_lines(kind: Kind, size: u8, lines: &mut [Numbers], bounds: (i32, i32)) {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: the processor has it
        unsafe { inverse_avx2(kind, size, lines, bounds) };
        return;
    }
    inverse_any(kind, size, lines, bounds);
}

/// By how many bits the numbers are cut between the two passes.
fn middle_shift(shape: Shape) -> u32 {
    match (shape.across.abs_diff(shape.down), shape.larger()) {
        (0, 0) | (1, 0 | 1) => 0,
        (0, 1) | (1, _) => 1,
        (0, _) => 2,
        (_, 2) => 1,
        _ => 2,
    }
}

const ROOT_HALF: i32 = 181;

/// `add_inverse` for blocks with sides of at most `SIDE`.
#[inline(always)]
fn add_within<S: Pixel, const SIDE: usize>(
    shape: Shape,
    kind: TransformType,
    coefficients: &[i32],
    (samples, stride): (&mut [S], usize),
) {
    let (width, height) = (shape.width(), shape.height());
    let (coded_width, coded_height) = shape.coded();
    let shift = middle_shift(shape);
    let rounding = (1 << shift) >> 1;
    let is_oblong = shape.across.abs_diff(shape.down) == 1;
    // the rows, by groups of columns
    let mut between = [[[0_i32; lanes::LANES]; SIDE]; SIDE];
    let between = &mut between[..width.div_ceil(lanes::LANES)];
    let count = lanes::LANES.min(coded_height);
    for y in (0..coded_height).step_by(lanes::LANES) {
        let mut lines = [Numbers::default(); SIDE];
        let mut any = 0;
        for (line, column) in lines[..coded_width]
            .iter_mut()
            .zip(coefficients.chunks_exact(coded_height))
        {
            if let Some(numbers) = column[y..].first_chunk() {
                line.0 = *numbers;
            } else {
                line.0[..count].copy_from_slice(&column[y..]);
            }
            any |= line.0.iter().fold(0, |any, value| any | value);
        }
        if any == 0 {
            continue;
        }
        if is_oblong {
            for line in &mut lines[..coded_width] {
                *line = (*line * ROOT_HALF + 128) >> 8;
            }
        }
        inverse_lines(
            kind.1,
            shape.across,
            &mut lines[..width],
            (S::LEAST_COEFFICIENT, !S::LEAST_COEFFICIENT),
        );
        for (group, lines) in between.iter_mut().zip(lines[..width].chunks(lanes::LANES)) {
            for (x, line) in lines.iter().enumerate() {
                let line = ((*line + rounding) >> shift as i32).clamp(LOW, HIGH);
                for (row, value) in group[y..y + count].iter_mut().zip(line.0) {
                    row[x] = value;
                }
            }
        }
    }
    for (group, rows) in between.iter().enumerate() {
        let mut lines = [Numbers::default(); SIDE];
        for (line, row) in lines[..coded_height].iter_mut().zip(rows) {
            line.0 = *row;
        }
        inverse_lines(kind.0, shape.down, &mut lines[..height], (LOW, HIGH));
        let start = group * lanes::LANES;
        for (row, line) in samples.chunks_mut(stride).zip(&lines[..height]) {
            let line = (*line + (1 << (FINAL_SHIFT - 1))) >> FINAL_SHIFT;
            let row = &mut row[start..width.min(start + lanes::LANES)];
            if let Some(row) = row.first_chunk_mut::<{ lanes::LANES }>() {
                add_line(row, line);
            } else {
                add_line(row, line);
            }
        }
    }
}

/// Compiled for a whole group of lanes as well, whose length is known then.
#[inline(always)]
fn add_line<S: Pixel>(row: &mut [S], line: Numbers) {
    for (sample, value) in row.iter_mut().zip(line.0) {
        *sample = S::clipped(sample.get() + value);
    }
}

#[inline(always)]
fn add_any<S: Pixel>(shape: Shape, kind: TransformType, coefficients: &[i32], to: (&mut [S], usize)) {
    match shape.larger() {
        0 | 1 => add_within::<S, 8>(shape, kind, coefficients, to),
        2 => add_within::<S, 16>(shape, kind, coefficients, to),
        3 => add_within::<S, MAX_CODED>(shape, kind, coefficients, to),
        _ => add_within::<S, MAX_SIDE>(shape, kind, coefficients, to),
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn add_avx2<S: Pixel>(shape: Shape, kind: TransformType, coefficients: &[i32], to: (&mut [S], usize)) {
    add_any(shape, kind, coefficients, to);
}

/// Adds the inverse transform of coefficients, column by column and with the distance of columns, to samples.
pub fn add_inverse<S: Pixel>(shape: Shape, kind: TransformType, coefficients: &[i32], to: (&mut [S], usize)) {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: the processor has it
        unsafe { add_avx2(shape, kind, coefficients, to) };
        return;
    }
    add_any(shape, kind, coefficients, to);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inverse_undoes_forward() {
        use Kind::{Adst, Dct, Flipped, Identity};
        let kinds = [Dct, Adst, Flipped, Identity];
        for across in 0..5_u8 {
            for down in across.saturating_sub(1)..(across + 2).min(5) {
                let shape = Shape::new(across, down);
                for kind in kinds.iter().flat_map(|&a| kinds.map(|b| TransformType(a, b))) {
                    if !kind.exists(shape) {
                        continue;
                    }
                    let (width, height) = (shape.width(), shape.height());
                    let residual: Vec<i16> = (0..shape.samples())
                        .map(|index| {
                            if shape.larger() == 4 {
                                let (x, y) = ((index % width) as f32, (index / width) as f32);
                                ((x * 0.2).cos() * 40.0 + (y * 0.15).sin() * 30.0) as i16
                            } else {
                                (index * index * 31 % 101) as i16 - 50
                            }
                        })
                        .collect();
                    let (coded_width, coded_height) = shape.coded();
                    let mut coefficients = vec![0.0; coded_width * coded_height];
                    forward(shape, kind, (&residual, width), &mut coefficients);
                    let rounded: Vec<i32> = coefficients.iter().map(|value| value.round() as i32).collect();
                    let mut samples = vec![128_u8; shape.samples()];
                    add_inverse(shape, kind, &rounded, (&mut samples, width));
                    let limit = if shape.larger() == 4 { 3 } else { 2 };
                    for (index, (&sample, &expected)) in samples.iter().zip(&residual).enumerate() {
                        let difference = i16::from(sample) - 128 - expected;
                        assert!(
                            difference.abs() <= limit,
                            "{width}x{height} {kind:?} {index}: {sample} {expected}"
                        );
                    }
                    let energy = |values: &mut dyn Iterator<Item = f32>| values.map(|value| value * value).sum::<f32>();
                    let ratio = energy(&mut coefficients.iter().copied())
                        / energy(&mut residual.iter().map(|&value| f32::from(value)))
                        / gain(shape).powi(2);
                    assert!((ratio - 1.0).abs() < 0.01, "{width}x{height} {kind:?}: {ratio}");
                }
            }
        }
    }
}
