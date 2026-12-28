//! Filter banks that split sound into bands of the same width and join them again.
#![expect(clippy::indexing_slicing, reason = "all lengths are those of the banks")]

use alloc::{vec, vec::Vec};
use core::f64::consts::PI;

use super::{super::channel::LINES, tables::WINDOW};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::{fft::Fft, lazy::LazyLock, simd};

/// Bands of the output.
pub(super) const BANDS: usize = 64;
/// Bands of the core.
pub(super) const LOW_BANDS: usize = BANDS / 2;
/// Steps in time of a frame.
pub(super) const SLOTS: usize = LINES / LOW_BANDS;

const WINDOW_LEN: usize = 10 * BANDS;
/// Samples in front of a slot that its bands depend on.
const HISTORY: usize = (WINDOW_LEN - BANDS) / 2;
/// Parts of the window that belong to one band.
const PARTS: usize = WINDOW_LEN / BANDS;
/// Levels are coded for samples of 16 bits.
const FULL_SCALE: f32 = 32_768.0;

/// Values of all bands, one row for each slot.
#[derive(Debug, Clone)]
pub(super) struct Slots<const N: usize, const ROWS: usize> {
    pub(super) re: [[f32; N]; ROWS],
    pub(super) im: [[f32; N]; ROWS],
}

impl<const N: usize, const ROWS: usize> Slots<N, ROWS> {
    pub(super) const SILENCE: Self = Self {
        re: [[0.0; N]; ROWS],
        im: [[0.0; N]; ROWS],
    };

    /// Moves the last rows to the start.
    pub(super) fn keep_last(&mut self, count: usize) {
        self.re.copy_within(ROWS - count.., 0);
        self.im.copy_within(ROWS - count.., 0);
    }
}

/// The second half has other signs than the first one.
fn window(index: usize) -> f32 {
    const HALF: usize = WINDOW_LEN / 2;
    if index <= HALF {
        WINDOW[index]
    } else {
        let mirrored = WINDOW[WINDOW_LEN - index];
        if (WINDOW_LEN - index).is_multiple_of(2 * BANDS) {
            -mirrored
        } else {
            mirrored
        }
    }
}

/// `scale * e ^ (pi i * part)`, real and imaginary parts apart.
fn turns(count: usize, scale: f32, part: impl Fn(usize) -> f64) -> [Vec<f32>; 2] {
    let value = |function: fn(f64) -> f64| {
        let values = (0..count).map(|index| (f64::from(scale) * function(PI * part(index))) as f32);
        values.collect()
    };
    [value(f64::cos), value(f64::sin)]
}

#[inline(always)]
fn turn((re, im): (f32, f32), cos: f32, sin: f32) -> (f32, f32) {
    (re * cos - im * sin, re * sin + im * cos)
}

/// Adds up the parts of the window, each for all bands.
#[inline(always)]
fn add_parts(samples: &[f32], window: &[f32; WINDOW_LEN / 2], sums: &mut [f32; BANDS]) {
    let parts = samples.as_chunks::<BANDS>().0;
    for (part, window) in parts.iter().zip(window.as_chunks::<BANDS>().0) {
        for ((sum, sample), factor) in sums.iter_mut().zip(part).zip(window) {
            *sum += sample * factor;
        }
    }
}

struct AnalysisTables {
    /// Every second value of the window, backwards.
    window: [f32; WINDOW_LEN / 2],
    before: [Vec<f32>; 2],
    after: [Vec<f32>; 2],
}

/// Splits the sound of the core.
#[derive(Debug, Clone)]
pub(super) struct Analysis {
    history: [f32; HISTORY],
    fft: Fft,
}

impl Analysis {
    pub(super) fn new() -> Self {
        Self {
            history: [0.0; HISTORY],
            fft: Fft::new(LOW_BANDS),
        }
    }

    /// Writes the rows from `start` on.
    pub(super) fn run<const ROWS: usize>(
        &mut self,
        samples: &[f32; LINES],
        out: &mut Slots<LOW_BANDS, ROWS>,
        start: usize,
    ) {
        static TABLES: LazyLock<AnalysisTables> = LazyLock::new(|| AnalysisTables {
            window: core::array::from_fn(|index| window(WINDOW_LEN - 2 - 2 * index)),
            before: turns(LOW_BANDS, 1.0, |index| index as f64 / 64.0),
            after: turns(LOW_BANDS, 2.0 * FULL_SCALE, |band| -(band as f64 + 0.5) / 128.0),
        });
        let AnalysisTables { window, before, after } = &*TABLES;
        let mut line = [0.0; HISTORY + LINES];
        line[..HISTORY].copy_from_slice(&self.history);
        line[HISTORY..].copy_from_slice(samples);
        for slot in 0..SLOTS {
            let place = slot * LOW_BANDS;
            // The sum over the parts of the window, still backwards.
            let mut sums = [0.0; BANDS];
            let sums = &mut sums;
            let samples = &line[place..place + WINDOW_LEN / 2];
            simd::dispatch!(
                add_parts,
                (samples: &[f32], window: &[f32; WINDOW_LEN / 2], sums: &mut [f32; BANDS])
            );
            // The transform of 64 real values has 64 different bands, of which every second one is computed and the others are their mirror images.
            let (mut re, mut im) = ([0.0; LOW_BANDS], [0.0; LOW_BANDS]);
            for index in 0..LOW_BANDS {
                let value = (sums[BANDS - 1 - index], sums[LOW_BANDS - 1 - index]);
                (re[index], im[index]) = turn(value, before[0][index], before[1][index]);
            }
            // Both parts are swapped to turn the other way.
            self.fft.run(&mut im, &mut re);
            let (out_re, out_im) = (&mut out.re[start + slot], &mut out.im[start + slot]);
            for band in 0..LOW_BANDS {
                let value = if band % 2 == 0 {
                    (re[band / 2], im[band / 2])
                } else {
                    let mirrored = LOW_BANDS - 1 - band / 2;
                    (re[mirrored], -im[mirrored])
                };
                (out_re[band], out_im[band]) = turn(value, after[0][band], after[1][band]);
            }
        }
        self.history.copy_from_slice(&line[LINES..]);
    }
}

/// Joins `size` bands, all of them or only the lower half for sound with the sample rate of the core.
#[derive(Debug, Clone)]
pub(super) struct Synthesis {
    size: usize,
    window: Vec<f32>,
    before: [Vec<f32>; 2],
    after: [Vec<f32>; 2],
    fft: Fft,
    /// Results of the transform for the last slots, each twice as long as a slot.
    lines: Vec<f32>,
    /// Which of them is the newest.
    newest: usize,
}

impl Synthesis {
    pub(super) fn new(size: usize) -> Self {
        let parts = size as f64;
        Self {
            size,
            window: (0..PARTS * size).map(|index| window(index * (BANDS / size))).collect(),
            before: turns(size, 1.0 / (BANDS as f32 * FULL_SCALE), |band| {
                // The same turn for both sizes, so that half of the bands give every second sample.
                -(band as f64 + 0.5) * (4 * BANDS - 1) as f64 / (2 * BANDS) as f64
            }),
            after: turns(size, 1.0, |index| index as f64 / (2.0 * parts)),
            fft: Fft::new(size),
            lines: vec![0.0; PARTS * 2 * size],
            newest: 0,
        }
    }

    pub(super) fn reset(&mut self) {
        self.lines.fill(0.0);
    }

    /// Writes the samples of a slot, as many as there are bands.
    #[expect(
        clippy::use_self,
        reason = "the macro makes a function of its own, which knows no `Self`"
    )]
    pub(super) fn run(&mut self, re: &[f32; BANDS], im: &[f32; BANDS], out: &mut [f32]) {
        let this = self;
        simd::dispatch!(
            Synthesis::join,
            (this: &mut Synthesis, re: &[f32; BANDS], im: &[f32; BANDS], out: &mut [f32])
        );
    }

    #[inline(always)]
    fn join(&mut self, re: &[f32; BANDS], im: &[f32; BANDS], out: &mut [f32]) {
        let size = self.size;
        let (mut even_re, mut even_im) = ([0.0; BANDS], [0.0; BANDS]);
        let (even_re, even_im) = (&mut even_re[..size], &mut even_im[..size]);
        for band in 0..size {
            let (value_re, value_im) = turn((re[band], im[band]), self.before[0][band], self.before[1][band]);
            // Together with its mirror image the spectrum is that of real sound, and its odd half follows from the even one.
            if band % 2 == 0 {
                (even_re[band / 2], even_im[band / 2]) = (value_re, value_im);
            } else {
                let mirrored = size - 1 - band / 2;
                (even_re[mirrored], even_im[mirrored]) = (value_re, -value_im);
            }
        }
        self.fft.run(even_im, even_re);

        self.newest = (self.newest + PARTS - 1) % PARTS;
        let line = &mut self.lines[self.newest * 2 * size..][..2 * size];
        let (first, second) = line.split_at_mut(size);
        for index in 0..size {
            let value = (even_re[index], even_im[index]);
            let (value_re, value_im) = turn(value, self.after[0][index], self.after[1][index]);
            first[index] = value_re;
            second[index] = -value_im;
        }

        let out = &mut out[..size];
        out.fill(0.0);
        for (part, window) in self.window.chunks_exact(size).enumerate() {
            let line = (self.newest + part) % PARTS * 2 * size;
            let half = part % 2 * size;
            let values = &self.lines[line + half..][..size];
            for ((out, value), factor) in out.iter_mut().zip(values).zip(window) {
                *out += value * factor;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The banks undo each other up to about -60 dB.
    #[test]
    fn bands_join_to_the_same_sound() {
        /// In samples of the core.
        const DELAY: usize = HISTORY + 1;
        let frames = 4;
        let sound: Vec<f32> = (0..frames * LINES)
            .map(|index| (index as f32 * index as f32 * 2e-4).sin() / 2.0)
            .collect();
        let mut analysis = Analysis::new();
        let mut slots = Box::new(Slots::<LOW_BANDS, SLOTS>::SILENCE);
        let (mut same, mut double) = (Synthesis::new(LOW_BANDS), Synthesis::new(BANDS));
        let (mut low, mut high) = (Vec::new(), Vec::new());
        for frame in sound.as_chunks::<LINES>().0 {
            analysis.run(frame, &mut slots, 0);
            for (re, im) in slots.re.iter().zip(&slots.im) {
                let widen = |row: &[f32; LOW_BANDS]| {
                    let mut wide = [0.0; BANDS];
                    wide[..LOW_BANDS].copy_from_slice(row);
                    wide
                };
                let mut out = [0.0; BANDS];
                same.run(&widen(re), &widen(im), &mut out[..LOW_BANDS]);
                low.extend_from_slice(&out[..LOW_BANDS]);
                double.run(&widen(re), &widen(im), &mut out);
                high.extend_from_slice(&out);
            }
        }
        let error = |delay: usize| {
            let pairs = sound.iter().zip(&low[delay..]).skip(LINES).take(LINES);
            pairs.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max)
        };
        let best = (0..LINES)
            .min_by(|&a, &b| error(a).total_cmp(&error(b)))
            .unwrap_or_default();
        assert_eq!(best, DELAY);
        assert!(error(best) < 2e-3, "{best}: {}", error(best));
        let energy = |sound: &[f32]| sound.iter().map(|sample| sample * sample).sum::<f32>() / sound.len() as f32;
        let ratio = energy(&high[2 * LINES..]) / energy(&low[LINES..]);
        assert!((ratio - 1.0).abs() < 1e-2, "{ratio}");
    }
}
