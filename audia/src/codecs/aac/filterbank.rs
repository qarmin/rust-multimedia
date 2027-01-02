//! From the spectrum to samples: transforms, windows and overlap.
#![expect(clippy::indexing_slicing, reason = "all lengths are those of the two blocks")]

use alloc::{vec, vec::Vec};
use core::f64::consts::{FRAC_PI_2, PI};

use super::channel::{LINES, SHORT_LINES, SHORT_WINDOWS, Sequence, Windows};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::{lazy::LazyLock, mdct::Dct4, simd};

/// Lines on both sides of the short windows, and of short slopes in long ones.
const FLAT: usize = (LINES - SHORT_LINES) / 2;
/// Of samples in the units of the codec.
const FULL_SCALE: f32 = 32_768.0;

/// Rising halves of windows.
struct Slopes {
    long: Vec<f32>,
    short: Vec<f32>,
}

impl Slopes {
    /// The sine, or the window of Kaiser and Bessel.
    fn get(is_kbd: bool) -> &'static Self {
        static SLOPES: LazyLock<[Slopes; 2]> = LazyLock::new(|| {
            [
                Slopes {
                    long: sine(LINES),
                    short: sine(SHORT_LINES),
                },
                Slopes {
                    long: kaiser_bessel(LINES, 4.0),
                    short: kaiser_bessel(SHORT_LINES, 6.0),
                },
            ]
        });
        &SLOPES[usize::from(is_kbd)]
    }
}

fn sine(len: usize) -> Vec<f32> {
    let value = |index: usize| (FRAC_PI_2 * (index as f64 + 0.5) / len as f64).sin() as f32;
    (0..len).map(value).collect()
}

fn kaiser_bessel(len: usize, alpha: f64) -> Vec<f32> {
    let half = len as f64 / 2.0;
    let weight = |index: usize| {
        let distance = (index as f64 - half) / half;
        bessel(PI * alpha * distance.mul_add(-distance, 1.0).max(0.0).sqrt())
    };
    let total: f64 = (0..=len).map(weight).sum();
    let mut sum = 0.0;
    (0..len)
        .map(|index| {
            sum += weight(index);
            (sum / total).sqrt() as f32
        })
        .collect()
}

/// The modified Bessel function of order 0.
fn bessel(x: f64) -> f64 {
    const TERMS: u32 = 60;
    let square = (x / 2.0).powi(2);
    let mut term = 1.0;
    let mut sum = 1.0;
    for index in 1..TERMS {
        term *= square / f64::from(index).powi(2);
        sum += term;
    }
    sum
}

/// Joins the blocks of one channel.
#[derive(Debug, Clone)]
pub(super) struct Overlap {
    /// Second half of the last block, with its window.
    last: Vec<f32>,
    was_kbd: bool,
}

impl Default for Overlap {
    fn default() -> Self {
        Self {
            last: vec![0.0; LINES],
            was_kbd: false,
        }
    }
}

#[derive(Debug)]
pub(super) struct Filterbank {
    long: Dct4,
    short: Dct4,
    left: Vec<f32>,
    right: Vec<f32>,
}

impl Filterbank {
    pub(super) fn new() -> Self {
        Self {
            long: Dct4::new(LINES),
            short: Dct4::new(SHORT_LINES),
            left: vec![0.0; LINES],
            right: vec![0.0; LINES],
        }
    }

    /// Changes `spectrum` and writes the next samples.
    #[expect(
        clippy::use_self,
        reason = "the macro makes a function of its own, which knows no `Self`"
    )]
    pub(super) fn run(
        &mut self,
        windows: &Windows,
        spectrum: &mut [f32; LINES],
        overlap: &mut Overlap,
        out: &mut [f32],
    ) {
        let this = self;
        simd::dispatch!(
            Filterbank::join,
            (
                this: &mut Filterbank,
                windows: &Windows,
                spectrum: &mut [f32; LINES],
                overlap: &mut Overlap,
                out: &mut [f32]
            )
        );
    }

    #[inline(always)]
    fn join(&mut self, windows: &Windows, spectrum: &mut [f32; LINES], overlap: &mut Overlap, out: &mut [f32]) {
        let before = Slopes::get(overlap.was_kbd);
        let slopes = Slopes::get(windows.is_kbd);
        overlap.was_kbd = windows.is_kbd;
        let Self {
            long,
            short,
            left,
            right,
        } = self;
        let lines = if windows.is_short() { SHORT_LINES } else { LINES };
        let scale = 1.0 / (lines as f32 * FULL_SCALE);
        for line in &mut *spectrum {
            *line *= scale;
        }

        if windows.is_short() {
            left.fill(0.0);
            right.fill(0.0);
            for (index, block) in spectrum.as_chunks_mut::<SHORT_LINES>().0.iter_mut().enumerate() {
                short.run(block);
                let (mut rising, mut falling) = ([0.0; SHORT_LINES], [0.0; SHORT_LINES]);
                Dct4::unfold(block, &mut rising, &mut falling);
                let first = if index == 0 { before } else { slopes };
                rise(&mut rising, &first.short);
                fall(&mut falling, &slopes.short);
                let start = FLAT + index * SHORT_LINES;
                add(left, right, start, &rising);
                add(left, right, start + SHORT_LINES, &falling);
            }
        } else {
            long.run(spectrum);
            if windows.sequence == Sequence::Long {
                join_long(spectrum, [&before.long, &slopes.long], &mut overlap.last, out);
                return;
            }
            Dct4::unfold(spectrum, left, right);
            if windows.sequence == Sequence::Stop {
                left[..FLAT].fill(0.0);
                rise(&mut left[FLAT..FLAT + SHORT_LINES], &before.short);
            } else {
                rise(left, &before.long);
            }
            if windows.sequence == Sequence::Start {
                fall(&mut right[FLAT..FLAT + SHORT_LINES], &slopes.short);
                right[FLAT + SHORT_LINES..].fill(0.0);
            } else {
                fall(right, &slopes.long);
            }
        }
        for ((out, left), last) in out.iter_mut().zip(&*left).zip(&overlap.last) {
            *out = left + last;
        }
        core::mem::swap(right, &mut overlap.last);
    }
}

/// What [`Dct4::unfold`], [`rise`], [`fall`] and the sum with the last block make for two long windows, without the steps in between.
#[inline(always)]
fn join_long(values: &[f32; LINES], [rising, falling]: [&[f32]; 2], last: &mut [f32], out: &mut [f32]) {
    const HALF: usize = LINES / 2;
    let (low, high) = values.split_at(HALF);
    let (first_rising, second_rising) = rising.split_at(HALF);
    let (first_last, second_last) = last.split_at_mut(HALF);
    let (first_out, second_out) = out.split_at_mut(HALF);
    for (((out, value), slope), last) in first_out.iter_mut().zip(high).zip(first_rising).zip(&*first_last) {
        *out = value * slope + last;
    }
    let values = high.iter().rev();
    for (((out, value), slope), last) in second_out.iter_mut().zip(values).zip(second_rising).zip(&*second_last) {
        *out = -value * slope + last;
    }
    let (second_falling, first_falling) = falling.split_at(HALF);
    for ((last, value), slope) in first_last
        .iter_mut()
        .zip(low.iter().rev())
        .zip(first_falling.iter().rev())
    {
        *last = -value * slope;
    }
    for ((last, value), slope) in second_last.iter_mut().zip(low).zip(second_falling.iter().rev()) {
        *last = -value * slope;
    }
}

const _: () = assert!(2 * FLAT + SHORT_LINES == LINES && SHORT_LINES * SHORT_WINDOWS == LINES);

#[inline(always)]
fn rise(samples: &mut [f32], slope: &[f32]) {
    for (sample, factor) in samples.iter_mut().zip(slope) {
        *sample *= factor;
    }
}

#[inline(always)]
fn fall(samples: &mut [f32], slope: &[f32]) {
    for (sample, factor) in samples.iter_mut().zip(slope.iter().rev()) {
        *sample *= factor;
    }
}

/// Adds a piece to a block that lies in two halves.
#[inline(always)]
fn add(left: &mut [f32], right: &mut [f32], start: usize, piece: &[f32]) {
    let both = left.iter_mut().chain(right.iter_mut()).skip(start);
    for (to, from) in both.zip(piece) {
        *to += from;
    }
}
