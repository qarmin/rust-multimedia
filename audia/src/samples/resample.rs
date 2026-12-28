//! Sound at another sample rate: a low pass of a sum of sines, one filter for each place between two old samples.

use alloc::{format, vec, vec::Vec};
use core::f64::consts::PI;

use crate::error::{Error, ErrorKind, Result};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;

/// Changes the sample rate of sound that comes piece by piece, interleaved.
///
/// Everything below 90 % of what the lower one of both rates can hold stays as it is, and what the new rate cannot hold is at least 90 dB lower. New sample `n` is the sound at the time `n / to`, so nothing is delayed; the last ones come with [`Self::finish`].
///
/// [`crate::ReaderOptions::sample_rate`] does the same for a whole file.
#[derive(Debug, Clone)]
pub struct Resampler {
    ratio: Ratio,
    filters: Filters,
    /// Old samples that are still needed, one list for each channel.
    planes: Vec<Vec<f32>>,
    /// Number of the first one in `planes`. Counted from half a filter in front of the sound, whose first sample has the number `Ratio::before`.
    first: u64,
    /// Where the filter of the next new sample begins, and how far behind it the place is.
    sample: u64,
    phase: u64,
    /// Number of the next new sample.
    next: u64,
}

/// Highest sample rate on both sides.
const MAX_RATE: u32 = 1 << 20;
/// Longer filters would only serve rates that nobody uses.
const MAX_STEP: u64 = 64;
/// Zero crossings on each side.
const CROSSINGS: f64 = 64.0;
/// Middle of the slope as a part of what the lower rate can hold; the slope ends at the whole of it.
const CUTOFF: f64 = 0.95;
/// Shape of the window of Kaiser, for 100 dB.
const BETA: f64 = 10.06;
/// Factors in a table with a filter for every place that can occur.
const MAX_FACTORS: u64 = 1 << 18;
/// Filters for the places between two samples when there are too many places. Those between two filters are a mixture of both, 110 dB away from the exact one.
const PLACES: f64 = 512.0;

impl Resampler {
    /// Refuses a rate of 0, more than 1048576 Hz and more than 64 times fewer samples.
    pub fn new(from: u32, to: u32, channels: u16) -> Result<Self> {
        let ratio = Ratio::new(from, to)?;
        if channels == 0 {
            return Err(Error::new(ErrorKind::InvalidRequest, "sound without channels"));
        }
        let mut resampler = Self {
            ratio,
            filters: Filters::new(ratio),
            planes: vec![Vec::new(); usize::from(channels)],
            first: 0,
            sample: 0,
            phase: 0,
            next: 0,
        };
        resampler.start_at(0, 0);
        Ok(resampler)
    }

    /// Takes interleaved samples and appends the new ones that they are enough for.
    pub fn push(&mut self, samples: &[f32], out: &mut Vec<f32>) {
        let channels = self.planes.len();
        let whole = samples.len() - samples.len() % channels;
        let samples = samples.get(..whole).unwrap_or_default();
        for (channel, plane) in self.planes.iter_mut().enumerate() {
            plane.extend(samples.iter().skip(channel).step_by(channels));
        }
        self.produce(u64::MAX, out);
    }

    /// Appends the last samples. What is pushed then is another sound.
    pub fn finish(&mut self, out: &mut Vec<f32>) {
        let held = self.held();
        let end = (self.first + held as u64).saturating_sub(self.ratio.before());
        let silence = self.ratio.half();
        for plane in &mut self.planes {
            plane.resize(held + silence, 0.0);
        }
        self.produce(end, out);
        self.start_at(0, 0);
    }

    /// Number of the next new sample.
    pub(crate) const fn next(&self) -> u64 {
        self.next
    }

    /// Goes on with the new sample `next` and with the old sample `input`, which must not lie behind [`Ratio::place`] of it. Sound in front of it is taken for silence.
    pub(crate) fn start_at(&mut self, next: u64, input: u64) {
        let (sample, phase) = self.ratio.place(next);
        let begin = input.saturating_add(self.ratio.before());
        self.first = sample.min(begin);
        self.sample = sample;
        self.phase = phase;
        self.next = next;
        let silence = (begin - self.first) as usize;
        for plane in &mut self.planes {
            plane.clear();
            plane.resize(silence, 0.0);
        }
    }

    fn held(&self) -> usize {
        self.planes.first().map_or(0, Vec::len)
    }

    /// Makes new samples while there are old ones and their places lie before `end`.
    fn produce(&mut self, end: u64, out: &mut Vec<f32>) {
        let held = self.held();
        let mut start = self.start();
        while self.sample < end && start.saturating_add(self.filters.taps) <= held {
            for plane in &self.planes {
                let samples = plane.get(start..start + self.filters.taps).unwrap_or_default();
                out.push(self.filters.apply(samples, self.phase));
            }
            self.phase += self.ratio.from;
            self.sample += self.phase / self.ratio.to;
            self.phase %= self.ratio.to;
            self.next += 1;
            start = self.start();
        }
        let done = start.min(held);
        for plane in &mut self.planes {
            plane.drain(..done);
        }
        self.first += done as u64;
    }

    /// Where the filter of the next new sample begins in `planes`.
    fn start(&self) -> usize {
        usize::try_from(self.sample - self.first).unwrap_or(usize::MAX)
    }
}

/// Two sample rates without their common factors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ratio {
    from: u64,
    to: u64,
}

impl Ratio {
    pub(crate) fn new(from: u32, to: u32) -> Result<Self> {
        check_rate(from)?;
        check_rate(to)?;
        let (from, to) = (u64::from(from), u64::from(to));
        if from > to * MAX_STEP {
            return Err(Error::unsupported(format!("a change from {from} Hz to {to} Hz")));
        }
        let common = common_factor(from, to);
        Ok(Self {
            from: from / common,
            to: to / common,
        })
    }

    /// Highest frequency of the filter as a part of what the old rate can hold.
    fn scale(self) -> f64 {
        (self.to as f64 / self.from as f64).min(1.0) * CUTOFF
    }

    /// Half of the length of a filter.
    fn half(self) -> usize {
        (CROSSINGS / self.scale()).ceil() as usize
    }

    /// Old samples that a filter needs in front of its place.
    fn before(self) -> u64 {
        self.half() as u64 - 1
    }

    /// The old sample at or in front of a new one and how far behind it that lies, in parts of `to`.
    pub(crate) fn place(self, new: u64) -> (u64, u64) {
        let place = u128::from(new) * u128::from(self.from);
        let to = u128::from(self.to);
        (u64::try_from(place / to).unwrap_or(u64::MAX), (place % to) as u64)
    }

    /// The first new sample at or behind an old one.
    pub(crate) fn first_behind(self, old: u64) -> u64 {
        let place = u128::from(old) * u128::from(self.to);
        u64::try_from(place.div_ceil(u128::from(self.from))).unwrap_or(u64::MAX)
    }

    /// The first old sample that a new one needs.
    pub(crate) fn needed(self, new: u64) -> u64 {
        self.place(new).0.saturating_sub(self.before())
    }
}

pub(crate) fn check_rate(rate: u32) -> Result<()> {
    if (1..=MAX_RATE).contains(&rate) {
        return Ok(());
    }
    let message = format!("a sample rate of {rate} Hz, 1 to {MAX_RATE} are possible");
    Err(Error::new(ErrorKind::InvalidRequest, message))
}

const fn common_factor(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

#[derive(Debug, Clone)]
struct Filters {
    /// One after another, `taps` factors each.
    factors: Vec<f32>,
    taps: usize,
    /// Filters for each part of a sample that a place can be away from it, `None` when every place has its own.
    density: Option<f64>,
}

impl Filters {
    fn new(ratio: Ratio) -> Self {
        let taps = 2 * ratio.half();
        let is_exact = ratio.to * taps as u64 <= MAX_FACTORS;
        // A filter for fewer samples is as much smoother as it is longer.
        let places = if is_exact {
            ratio.to as f64
        } else {
            (PLACES * ratio.scale()).ceil()
        };
        let count = places as usize + usize::from(!is_exact);
        let mut factors = Vec::with_capacity(count * taps);
        for place in 0..count {
            factors.extend(filter(ratio, place as f64 / places));
        }
        Self {
            factors,
            taps,
            density: (!is_exact).then(|| places / ratio.to as f64),
        }
    }

    fn apply(&self, samples: &[f32], phase: u64) -> f32 {
        let at = |index: usize| dot(samples, self.factors.get(index * self.taps..).unwrap_or_default());
        let Some(density) = self.density else {
            return at(phase as usize);
        };
        let place = phase as f64 * density;
        let index = place as usize;
        let part = (place - index as f64) as f32;
        let (near, far) = (at(index), at(index + 1));
        near + (far - near) * part
    }
}

/// The filter for a place that lies `shift` of a sample behind the middle one.
fn filter(ratio: Ratio, shift: f64) -> impl Iterator<Item = f32> {
    let half = ratio.half();
    let scale = ratio.scale();
    let edge = bessel(BETA);
    let factors: Vec<_> = (0..2 * half)
        .map(|tap| {
            let place = (tap as f64 + 1.0) - half as f64 - shift;
            sinc(place * scale) * window(place / half as f64, BETA) / edge
        })
        .collect();
    let sum: f64 = factors.iter().sum();
    factors.into_iter().map(move |factor| (factor / sum) as f32)
}

/// Sums eight products at once, which compilers only do when it is written like this.
pub(crate) fn dot(samples: &[f32], filter: &[f32]) -> f32 {
    let (samples, rest) = samples.as_chunks::<8>();
    let (filters, last) = filter.split_at_checked(samples.len() * 8).unwrap_or((filter, &[]));
    let mut sums = [0.0; 8];
    for (samples, filter) in samples.iter().zip(filters.as_chunks::<8>().0) {
        for ((sum, sample), factor) in sums.iter_mut().zip(samples).zip(filter) {
            *sum += sample * factor;
        }
    }
    let rest: f32 = rest.iter().zip(last).map(|(sample, factor)| sample * factor).sum();
    sums.iter().sum::<f32>() + rest
}

pub(crate) fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-9 { 1.0 } else { (PI * x).sin() / (PI * x) }
}

/// The window of Kaiser between -1 and 1, whose middle is `bessel(beta)`.
pub(crate) fn window(x: f64, beta: f64) -> f64 {
    bessel(beta * (1.0 - x * x).max(0.0).sqrt())
}

/// The modified Bessel function of order 0 as a sum.
pub(crate) fn bessel(x: f64) -> f64 {
    let quarter = x * x / 4.0;
    let mut term = 1.0;
    let mut sum = 1.0;
    for index in 1..40 {
        term *= quarter / f64::from(index * index);
        sum += term;
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, hertz: f64, count: usize) -> Vec<f32> {
        (0..count)
            .map(|index| (2.0 * PI * hertz * index as f64 / f64::from(rate)).sin() as f32)
            .collect()
    }

    fn resampled(from: u32, to: u32, samples: &[f32], piece: usize) -> Vec<f32> {
        let mut resampler = Resampler::new(from, to, 1).unwrap();
        let mut out = Vec::new();
        for piece in samples.chunks(piece) {
            resampler.push(piece, &mut out);
        }
        resampler.finish(&mut out);
        out
    }

    #[test]
    fn a_tone_stays_a_tone() {
        for (from, to) in [
            (44_100, 16_000),
            (44_100, 48_000),
            (48_000, 44_100),
            (8_000, 48_000),
            (192_000, 11_025),
            (44_100, 44_101),
            (96_000, 44_099),
        ] {
            let out = resampled(from, to, &tone(from, 1000.0, from as usize / 4), 777);
            let expected = tone(to, 1000.0, out.len());
            assert_eq!(out.len(), (from as usize / 4 * to as usize).div_ceil(from as usize));
            let ends = to as usize / 50;
            for (index, (a, b)) in out.iter().zip(&expected).enumerate() {
                if (ends..out.len() - ends).contains(&index) {
                    assert!((a - b).abs() < 1e-4, "{from} to {to}: {index}, {a} {b}");
                }
            }
        }
    }

    #[test]
    fn what_the_new_rate_cannot_hold_is_gone() {
        for hertz in [8_000.0, 9_000.0, 15_000.0, 21_000.0] {
            let out = resampled(44_100, 16_000, &tone(44_100, hertz, 20_000), 4096);
            let middle = &out[500..out.len() - 500];
            assert!(middle.iter().all(|value| value.abs() < 1e-4), "{hertz}");
        }
    }

    #[test]
    fn pieces_and_other_channels_do_not_matter() {
        let left = tone(44_100, 440.0, 5000);
        let right = tone(44_100, 3000.0, 5000);
        let whole = resampled(44_100, 32_000, &left, 5000);
        assert_eq!(resampled(44_100, 32_000, &left, 1), whole);
        let both: Vec<_> = left.iter().zip(&right).flat_map(|(&a, &b)| [a, b]).collect();
        let mut resampler = Resampler::new(44_100, 32_000, 2).unwrap();
        let mut out = Vec::new();
        resampler.push(&both, &mut out);
        resampler.finish(&mut out);
        assert_eq!(out.iter().step_by(2).copied().collect::<Vec<_>>(), whole);
        let right = resampled(44_100, 32_000, &right, 100);
        assert_eq!(out.iter().skip(1).step_by(2).copied().collect::<Vec<_>>(), right);
    }

    #[test]
    fn a_later_start_gives_the_same_samples() {
        let sound = tone(48_000, 700.0, 9000);
        let whole = resampled(48_000, 44_100, &sound, 9000);
        for next in [0, 5, 60, 4000, 8000] {
            let mut resampler = Resampler::new(48_000, 44_100, 1).unwrap();
            let input = resampler.ratio.needed(next);
            resampler.start_at(next, input);
            let mut out = Vec::new();
            resampler.push(&sound[input as usize..], &mut out);
            resampler.finish(&mut out);
            assert_eq!(out, whole[next as usize..], "{next}");
        }
    }

    #[test]
    fn senseless_rates_are_refused() {
        for (from, to) in [(0, 1), (1, 0), (u32::MAX, 48_000)] {
            let error = Resampler::new(from, to, 1).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidRequest);
        }
        let error = Resampler::new(192_000, 1000, 1).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        Resampler::new(8000, 16_000, 0).unwrap_err();
    }

    #[test]
    fn short_sound_has_its_length() {
        assert!(resampled(44_100, 48_000, &[], 1).is_empty());
        assert_eq!(resampled(44_100, 44_100, &[1.0, 0.0], 1).len(), 2);
        assert_eq!(resampled(48_000, 8_000, &[0.5], 1).len(), 1);
    }
}
