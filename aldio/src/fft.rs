//! The fast Fourier transform.
#![expect(
    clippy::indexing_slicing,
    reason = "all slices have lengths that follow from the size of the transform"
)]

#[cfg(feature = "opus")]
pub(crate) mod fifteen;

use alloc::{vec, vec::Vec};
use core::{
    f64::consts::{FRAC_1_SQRT_2, PI},
    ops::{Add, Mul, Sub},
};

#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::simd::{self, Plain, Single, Vectors};

/// Real and imaginary part.
type Complex<T = f32> = [T; 2];

/// `e ^ (-2 pi i * part)`
pub(crate) fn turn(part: f64) -> Complex {
    let angle = -2.0 * PI * part;
    [angle.cos() as f32, angle.sin() as f32]
}

/// Energies of the frequencies of a real signal, whose length is a power of two from 8 on.
#[cfg(any(feature = "fingerprint", feature = "analyze"))]
#[derive(Debug, Clone)]
pub(crate) struct Spectrum {
    turns: Vec<Complex>,
    fft: Fft,
    re: Vec<f32>,
    im: Vec<f32>,
}

#[cfg(any(feature = "fingerprint", feature = "analyze"))]
impl Spectrum {
    pub(crate) fn new(size: usize) -> Self {
        debug_assert!(size.is_power_of_two() && size >= 8);
        let half = size / 2;
        Self {
            turns: (0..=half).map(|index| turn(index as f64 / size as f64)).collect(),
            fft: Fft::new(half),
            re: vec![0.0; half],
            im: vec![0.0; half],
        }
    }

    /// Writes one more value than half of the samples.
    pub(crate) fn run(&mut self, samples: impl IntoIterator<Item = f32>, energies: &mut [f32]) {
        let half = self.re.len();
        let mut samples = samples.into_iter();
        // Pairs of samples are taken for complex numbers, whose spectrum is then split into those of both.
        for (re, im) in self.re.iter_mut().zip(&mut self.im) {
            *re = samples.next().unwrap_or(0.0);
            *im = samples.next().unwrap_or(0.0);
        }
        self.fft.run(&mut self.re, &mut self.im);
        for (index, energy) in energies[..=half].iter_mut().enumerate() {
            let (low, high) = (index % half, (half - index) % half);
            let (even_r, even_i) = (self.re[low] + self.re[high], self.im[low] - self.im[high]);
            let (odd_r, odd_i) = (self.im[low] + self.im[high], self.re[high] - self.re[low]);
            let [cos, sin] = self.turns[index];
            let re = (even_r + odd_r * cos - odd_i * sin) / 2.0;
            let im = (even_i + odd_r * sin + odd_i * cos) / 2.0;
            *energy = re * re + im * im;
        }
    }
}

/// Parts that a step splits the numbers into.
const RADIX: usize = 8;

/// FFT without reordering: every step reads one buffer and writes the other (Stockham). It takes steps of eight parts and at the end one of four or two.
#[derive(Debug, Clone)]
pub(crate) struct Fft {
    size: usize,
    /// For the first step: the turns of each part but the first one, real parts and imaginary ones apart.
    first: Vec<f32>,
    /// For the later steps: the turns that belong to each row of butterflies.
    later: Vec<Vec<[Complex; RADIX - 1]>>,
    re: Vec<f32>,
    im: Vec<f32>,
}

impl Fft {
    /// The size is a power of two from 4 on.
    pub(crate) fn new(size: usize) -> Self {
        debug_assert!(size.is_power_of_two() && size >= 4);
        let part = |index: usize, times: usize, len: usize| turn((index * (times + 1)) as f64 / len as f64);
        let rows = size / RADIX;
        let first = (0..2 * (RADIX - 1)).flat_map(|column| {
            (0..rows).map(move |index| turn((index * (column / 2 + 1)) as f64 / size as f64)[column % 2])
        });
        let lens = core::iter::successors(Some(rows), |len| Some(len / RADIX)).take_while(|&len| len >= RADIX);
        Self {
            size,
            first: first.collect(),
            later: lens
                .map(|len| {
                    let rows = 0..len / RADIX;
                    rows.map(|index| core::array::from_fn(|times| part(index, times, len)))
                        .collect()
                })
                .collect(),
            re: vec![0.0; size],
            im: vec![0.0; size],
        }
    }

    /// The sums of `x[k] * e ^ (-2 pi i * n * k / size)`.
    #[expect(
        clippy::use_self,
        reason = "the macro makes a function of its own, which knows no `Self`"
    )]
    pub(crate) fn run(&mut self, re: &mut [f32], im: &mut [f32]) {
        let this = self;
        simd::dispatch!(Fft::run_in, vectors, (this: &mut Fft, re: &mut [f32], im: &mut [f32]));
    }

    #[inline(always)]
    fn run_in<V: Vectors>(vectors: V, this: &mut Self, re: &mut [f32], im: &mut [f32]) {
        this.run_with(vectors, re, im);
    }

    #[inline(always)]
    pub(crate) fn run_with<V: Vectors>(&mut self, vectors: V, re: &mut [f32], im: &mut [f32]) {
        let size = self.size;
        let mut outside = (&mut re[..size], &mut im[..size]);
        let mut inside = (&mut self.re[..size], &mut self.im[..size]);
        // Which buffer holds the numbers after the last step.
        let mut is_moved = size >= RADIX;
        let mut stride = if is_moved { RADIX } else { 1 };
        if is_moved {
            let rows = size / RADIX;
            let (from, to) = ((&*outside.0, &*outside.1), (&mut *inside.0, &mut *inside.1));
            if rows >= V::COUNT {
                first_step(vectors, &self.first, from, to);
            } else if rows >= Plain::COUNT {
                first_step(Plain, &self.first, from, to);
            } else {
                first_step(Single, &self.first, from, to);
            }
        }
        for turns in &self.later {
            step(vectors, turns, stride, &mut outside, &mut inside, is_moved);
            stride *= RADIX;
            is_moved = !is_moved;
        }
        if stride < size {
            let (from, to) = in_order(&mut outside, &mut inside, is_moved);
            if stride >= V::COUNT {
                last_step(vectors, stride, from, to);
            } else {
                last_step(Single, stride, from, to);
            }
            is_moved = !is_moved;
        }
        if is_moved {
            outside.0.copy_from_slice(inside.0);
            outside.1.copy_from_slice(inside.1);
        }
    }
}

/// Real and imaginary parts of all numbers.
type Numbers<'a> = (&'a [f32], &'a [f32]);
type NumbersMut<'a> = (&'a mut [f32], &'a mut [f32]);

/// What the next step reads and what it writes.
#[inline(always)]
fn in_order<'a, 'b>(
    outside: &'a mut NumbersMut<'b>,
    inside: &'a mut NumbersMut<'b>,
    is_moved: bool,
) -> (Numbers<'a>, NumbersMut<'a>) {
    let (from, to) = if is_moved { (inside, outside) } else { (outside, inside) };
    ((from.0, from.1), (to.0, to.1))
}

/// The step whose butterflies lie next to each other.
#[inline(always)]
fn first_step<V: Vectors>(vectors: V, turns: &[f32], (re, im): Numbers<'_>, (to_re, to_im): NumbersMut<'_>) {
    let rows = re.len() / RADIX;
    let (re, im) = (parts(re, rows), parts(im, rows));
    let to_re = &mut to_re.as_chunks_mut::<RADIX>().0[..rows];
    let to_im = &mut to_im.as_chunks_mut::<RADIX>().0[..rows];
    for at in (0..rows).step_by(V::COUNT) {
        let mut from = [[vectors.splat(0.0); 2]; RADIX];
        for (from, (re, im)) in from.iter_mut().zip(re.iter().zip(&im)) {
            *from = load(vectors, (re, im), at);
        }
        let mut columns = eight(vectors, from);
        for (index, column) in columns[1..].iter_mut().enumerate() {
            let place = 2 * index * rows + at;
            let turn = [vectors.load(&turns[place..]), vectors.load(&turns[place + rows..])];
            *column = turned(*column, turn);
        }
        let (mut real, mut imaginary) = ([vectors.splat(0.0); RADIX], [vectors.splat(0.0); RADIX]);
        for (part, [re, im]) in columns.into_iter().enumerate() {
            real[part] = re;
            imaginary[part] = im;
        }
        vectors.store_columns(real, &mut to_re[at..]);
        vectors.store_columns(imaginary, &mut to_im[at..]);
    }
}

/// The later steps, where `stride` butterflies in a row share their turns.
#[inline(always)]
fn step<'b, V: Vectors>(
    vectors: V,
    turns: &[[Complex; RADIX - 1]],
    stride: usize,
    outside: &mut NumbersMut<'b>,
    inside: &mut NumbersMut<'b>,
    is_moved: bool,
) {
    let ((re, im), (to_re, to_im)) = in_order(outside, inside, is_moved);
    let quarter = re.len() / RADIX;
    let (re, im) = (parts(re, quarter), parts(im, quarter));
    let to = to_re
        .chunks_exact_mut(RADIX * stride)
        .zip(to_im.chunks_exact_mut(RADIX * stride));
    for (row, ((to_re, to_im), turns)) in to.zip(turns).enumerate() {
        let mut wide_turns = [[vectors.splat(0.0); 2]; RADIX - 1];
        for (wide, [cos, sin]) in wide_turns.iter_mut().zip(turns) {
            *wide = [vectors.splat(*cos), vectors.splat(*sin)];
        }
        for at in (0..stride).step_by(V::COUNT) {
            let place = row * stride + at;
            let mut from = [[vectors.splat(0.0); 2]; RADIX];
            for (from, (re, im)) in from.iter_mut().zip(re.iter().zip(&im)) {
                *from = load(vectors, (re, im), place);
            }
            let mut columns = eight(vectors, from);
            if row > 0 {
                for (column, turn) in columns[1..].iter_mut().zip(wide_turns) {
                    *column = turned(*column, turn);
                }
            }
            for (part, [re, im]) in columns.into_iter().enumerate() {
                vectors.store(re, &mut to_re[part * stride + at..]);
                vectors.store(im, &mut to_im[part * stride + at..]);
            }
        }
    }
}

/// Four or two parts are left, which need no turns any more.
#[inline(always)]
fn last_step<V: Vectors>(vectors: V, stride: usize, (re, im): Numbers<'_>, (to_re, to_im): NumbersMut<'_>) {
    let from = (re, im);
    let is_four = re.len() / stride == 4;
    for at in (0..stride).step_by(V::COUNT) {
        let (a, b) = (load(vectors, from, at), load(vectors, from, stride + at));
        if is_four {
            let (c, d) = (
                load(vectors, from, 2 * stride + at),
                load(vectors, from, 3 * stride + at),
            );
            for (part, [re, im]) in four([a, b, c, d]).into_iter().enumerate() {
                vectors.store(re, &mut to_re[part * stride + at..]);
                vectors.store(im, &mut to_im[part * stride + at..]);
            }
        } else {
            for (part, [re, im]) in [add(a, b), sub(a, b)].into_iter().enumerate() {
                vectors.store(re, &mut to_re[part * stride + at..]);
                vectors.store(im, &mut to_im[part * stride + at..]);
            }
        }
    }
}

#[inline(always)]
pub(crate) fn load<V: Vectors>(vectors: V, (re, im): Numbers<'_>, at: usize) -> Complex<V::Vector> {
    [vectors.load(&re[at..]), vectors.load(&im[at..])]
}

#[inline(always)]
fn parts(data: &[f32], len: usize) -> [&[f32]; RADIX] {
    let mut parts = [data; RADIX];
    for (index, part) in parts.iter_mut().enumerate() {
        *part = &data[index * len..][..len];
    }
    parts
}

/// The transform of eight numbers in each lane.
#[inline(always)]
fn eight<V: Vectors>(vectors: V, x: [Complex<V::Vector>; 8]) -> [Complex<V::Vector>; 8] {
    let half = vectors.splat(FRAC_1_SQRT_2 as f32);
    let [even_0, even_1, even_2, even_3] = four([x[0], x[2], x[4], x[6]]);
    let [odd_0, [re_1, im_1], [re_2, im_2], [re_3, im_3]] = four([x[1], x[3], x[5], x[7]]);
    // Turned by one, two and three eighths of a circle.
    let odd_1 = [(im_1 + re_1) * half, (im_1 - re_1) * half];
    let odd_2 = [im_2, -re_2];
    let odd_3 = [(im_3 - re_3) * half, (im_3 + re_3) * -half];
    [
        add(even_0, odd_0),
        add(even_1, odd_1),
        add(even_2, odd_2),
        add(even_3, odd_3),
        sub(even_0, odd_0),
        sub(even_1, odd_1),
        sub(even_2, odd_2),
        sub(even_3, odd_3),
    ]
}

#[inline(always)]
fn four<T: Copy + Add<Output = T> + Sub<Output = T>>([a, b, c, d]: [Complex<T>; 4]) -> [Complex<T>; 4] {
    let (sum, difference) = (add(a, c), sub(a, c));
    let (odd_sum, [re, im]) = (add(b, d), sub(b, d));
    // The difference of the odd parts is turned by -i.
    [
        add(sum, odd_sum),
        [difference[0] + im, difference[1] - re],
        sub(sum, odd_sum),
        [difference[0] - im, difference[1] + re],
    ]
}

#[inline(always)]
fn add<T: Copy + Add<Output = T>>(a: Complex<T>, b: Complex<T>) -> Complex<T> {
    [a[0] + b[0], a[1] + b[1]]
}

#[inline(always)]
fn sub<T: Copy + Sub<Output = T>>(a: Complex<T>, b: Complex<T>) -> Complex<T> {
    [a[0] - b[0], a[1] - b[1]]
}

#[inline(always)]
pub(crate) fn turned<T>([re, im]: Complex<T>, [cos, sin]: Complex<T>) -> Complex<T>
where
    T: Copy + Add<Output = T> + Sub<Output = T> + Mul<Output = T>,
{
    [re * cos - im * sin, re * sin + im * cos]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(len: usize) -> Vec<f32> {
        let mut state = 1_u32;
        let mut next = || {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (state >> 16) as f32 / 65536.0 - 0.5
        };
        (0..len).map(|_| next()).collect()
    }

    #[test]
    fn follows_the_definition() {
        for size in [4, 8, 16, 32, 64, 128, 256, 512, 2048] {
            let (x, y) = (noise(size), noise(2 * size)[size..].to_vec());
            let (mut re, mut im) = (x.clone(), y.clone());
            Fft::new(size).run(&mut re, &mut im);
            let (mut plain_re, mut plain_im) = (x.clone(), y.clone());
            Fft::new(size).run_with(Plain, &mut plain_re, &mut plain_im);
            assert_eq!((&re, &im), (&plain_re, &plain_im), "both builds give the same");
            compare(&x, &y, &re, &im);
        }
    }

    #[cfg(feature = "opus")]
    #[test]
    fn sizes_with_fifteen_follow_the_definition() {
        for size in [60, 120, 240, 480] {
            let (x, y) = (noise(size), noise(2 * size)[size..].to_vec());
            let (mut re, mut im) = (x.clone(), y.clone());
            fifteen::FifteenFft::new(size).run_with(Plain, &mut re, &mut im);
            compare(&x, &y, &re, &im);
        }
    }

    fn compare(x: &[f32], y: &[f32], re: &[f32], im: &[f32]) {
        let size = x.len();
        for n in (0..size).step_by(size.div_ceil(64)) {
            let mut sum = [0.0; 2];
            for k in 0..size {
                let (sin, cos) = (-2.0 * PI * (n * k % size) as f64 / size as f64).sin_cos();
                let (re, im) = (f64::from(x[k]), f64::from(y[k]));
                sum[0] += re * cos - im * sin;
                sum[1] += re * sin + im * cos;
            }
            let worst = (sum[0] - f64::from(re[n])).abs().max((sum[1] - f64::from(im[n])).abs());
            assert!(worst < 1e-6 * (size as f64).sqrt(), "{size} {n}: {worst}");
        }
    }

    #[cfg(any(feature = "fingerprint", feature = "analyze"))]
    #[test]
    fn energies_follow_the_definition() {
        let x = noise(64);
        let mut energies = [0.0; 33];
        Spectrum::new(64).run(x.iter().copied(), &mut energies);
        for (k, &energy) in energies.iter().enumerate() {
            let sum = |part: fn(f64) -> f64| -> f64 {
                let terms = x.iter().enumerate();
                terms
                    .map(|(n, &x)| f64::from(x) * part(2.0 * PI * (n * k) as f64 / 64.0))
                    .sum()
            };
            let expected = sum(f64::cos).powi(2) + sum(f64::sin).powi(2);
            assert!((f64::from(energy) - expected).abs() < 1e-3, "{k}: {energy} {expected}");
        }
    }
}
