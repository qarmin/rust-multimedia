//! The transform behind codecs with overlapping blocks: a DCT of type IV, computed with an FFT of a quarter of the block.
#![expect(
    clippy::indexing_slicing,
    reason = "all slices have lengths that follow from the size of the transform"
)]

use alloc::{vec, vec::Vec};

#[cfg(feature = "opus")]
use crate::fft::fifteen::FifteenFft;
use crate::{
    fft::{Fft, load, turn, turned},
    simd::{self, Plain, Single, Vectors},
};

/// Half of a transform has to fill the longest vectors.
const SMALLEST_FOR_VECTORS: usize = 8;

/// The FFT inside, by the kind of its size.
#[derive(Debug, Clone)]
enum Inner {
    PowerOfTwo(Fft),
    #[cfg(feature = "opus")]
    Fifteen(FifteenFft),
}

impl Inner {
    fn new(size: usize) -> Self {
        #[cfg(feature = "opus")]
        if !size.is_power_of_two() {
            return Self::Fifteen(FifteenFft::new(size));
        }
        Self::PowerOfTwo(Fft::new(size))
    }

    #[inline(always)]
    fn run_with<V: Vectors>(&mut self, vectors: V, re: &mut [f32], im: &mut [f32]) {
        match self {
            Self::PowerOfTwo(fft) => fft.run_with(vectors, re, im),
            #[cfg(feature = "opus")]
            Self::Fifteen(fft) => fft.run_with(vectors, re, im),
        }
    }
}

/// Transforms `size` coefficients, a power of two from 8 on or with the feature `opus` fifteen times one, into as many values.
///
/// A block of `2 * size` samples follows from them by symmetry, see [`Dct4::unfold`].
#[derive(Debug, Clone)]
pub(crate) struct Dct4 {
    size: usize,
    /// Turns in front of the FFT and behind it.
    cos: Vec<f32>,
    sin: Vec<f32>,
    fft: Inner,
    re: Vec<f32>,
    im: Vec<f32>,
}

impl Dct4 {
    pub(crate) fn new(size: usize) -> Self {
        debug_assert!(size >= 8);
        let half = size / 2;
        let turns = (0..half).map(|index| turn((8 * index + 1) as f64 / (16 * size) as f64));
        let (cos, sin) = turns.map(<(f32, f32)>::from).unzip();
        Self {
            size,
            cos,
            sin,
            fft: Inner::new(half),
            re: vec![0.0; half],
            im: vec![0.0; half],
        }
    }

    /// Replaces `x` by the sums of `x[k] * cos(pi / size * (n + 1/2) * (k + 1/2))`.
    #[expect(
        clippy::use_self,
        reason = "the macro makes a function of its own, which knows no `Self`"
    )]
    pub(crate) fn run(&mut self, x: &mut [f32]) {
        if (self.size / 2).is_multiple_of(SMALLEST_FOR_VECTORS) {
            let this = self;
            simd::dispatch!(Dct4::run_with, vectors, (this: &mut Dct4, x: &mut [f32]));
        } else if (self.size / 2).is_multiple_of(Plain::COUNT) {
            let this = self;
            simd::dispatch!(Dct4::run_in_fours, (this: &mut Dct4, x: &mut [f32]));
        } else {
            Self::run_with(Single, self, x);
        }
    }

    #[inline(always)]
    fn run_in_fours(this: &mut Self, x: &mut [f32]) {
        Self::run_with(Plain, this, x);
    }

    #[inline(always)]
    fn run_with<V: Vectors>(vectors: V, this: &mut Self, x: &mut [f32]) {
        let half = this.size / 2;
        let x = &mut x[..this.size].as_chunks_mut::<2>().0[..half];
        let (cos, sin) = (&this.cos[..half], &this.sin[..half]);
        let (re, im) = (&mut this.re[..half], &mut this.im[..half]);
        for start in (0..half).step_by(V::COUNT) {
            let [first, _] = vectors.load_pairs(&x[start..]);
            let [_, last] = vectors.load_pairs(&x[half - V::COUNT - start..]);
            let [turned_r, turned_i] = turned([first, vectors.reversed(last)], load(vectors, (cos, sin), start));
            vectors.store_at(turned_r, re, start);
            vectors.store_at(turned_i, im, start);
        }
        this.fft.run_with(vectors, re, im);
        for start in (0..half).step_by(V::COUNT) {
            let end = half - V::COUNT - start;
            let [first, _] = turned(load(vectors, (re, im), start), load(vectors, (cos, sin), start));
            let [_, last] = turned(load(vectors, (re, im), end), load(vectors, (cos, sin), end));
            vectors.store_pairs([first, -vectors.reversed(last)], &mut x[start..]);
        }
    }

    /// Both halves of the block that belong to the output of [`Self::run`], before the window.
    #[inline(always)]
    pub(crate) fn unfold(values: &[f32], left: &mut [f32], right: &mut [f32]) {
        let half = values.len() / 2;
        let (low, high) = values.split_at(half);
        let (rising, falling) = left.split_at_mut(half);
        rising.copy_from_slice(high);
        for (to, from) in falling.iter_mut().zip(high.iter().rev()) {
            *to = -from;
        }
        let (first, second) = right.split_at_mut(half);
        for (to, from) in first.iter_mut().zip(low.iter().rev()) {
            *to = -from;
        }
        for (to, from) in second.iter_mut().zip(low) {
            *to = -from;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::PI;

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
        let sizes = [8, 16, 32, 64, 128, 1024].into_iter();
        #[cfg(feature = "opus")]
        let sizes = sizes.chain([120, 240, 480, 960]);
        for size in sizes {
            let x = noise(size);
            let mut found = x.clone();
            Dct4::new(size).run(&mut found);
            let (mut left, mut right) = (vec![0.0; size], vec![0.0; size]);
            Dct4::unfold(&found, &mut left, &mut right);
            for (n, &found) in left.iter().chain(&right).enumerate() {
                let phase = PI / (4 * size) as f64 * (2 * n + 1 + size) as f64;
                let terms = x.iter().enumerate();
                let expected: f64 = terms
                    .map(|(k, &x)| f64::from(x) * (phase * (2 * k + 1) as f64).cos())
                    .sum();
                assert!(
                    (f64::from(found) - expected).abs() < 2e-5 * (size as f64).sqrt(),
                    "{size} {n}"
                );
            }
        }
    }
}
