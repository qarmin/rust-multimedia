//! Makes the high bands of one channel: copies of low ones with the levels that were coded (ISO/IEC 14496-3, 4.6.18.6 and 4.6.18.7).
#![expect(
    clippy::indexing_slicing,
    reason = "bands are below 64 and slots within the reach of a grid, both are checked when they are read"
)]

use super::{
    super::channel::LINES,
    bands::{Bands, Header, MAX_NOISE_BANDS},
    grid::MAX_ENVELOPES,
    levels::Levels,
    qmf::{Analysis, BANDS, LOW_BANDS, SLOTS, Slots},
    tables::NOISE,
};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::simd;

/// Slots that the envelopes may reach into the next frame.
const TAIL: usize = 6;
/// Slots of a frame with its tail.
pub(super) const REACH: usize = SLOTS + TAIL;
/// Slots by which the core is ahead, so that copies can look back.
const AHEAD: usize = 2;
/// Slots of the core that the last frame leaves for this one.
const KEPT: usize = TAIL + AHEAD;
const LOW_ROWS: usize = KEPT + SLOTS;
/// Slots before the current one that take part in smoothing.
const SMOOTH: usize = 4;
/// Weights of the current slot and of those before it.
const WEIGHTS: [f32; SMOOTH + 1] = [0.333_333_33, 0.301_502_83, 0.218_169_5, 0.115_163_83, 0.031_830_5];
/// Keeps quotients of energies finite.
const TINY: f32 = 1e-12;

pub(super) type Spectrum = Slots<BANDS, REACH>;
type Row = [f32; BANDS];

/// What a frame says about the high bands of a channel.
#[derive(Clone, Copy)]
pub(super) struct Frame<'a> {
    pub(super) header: &'a Header,
    pub(super) bands: &'a Bands,
    pub(super) levels: &'a Levels,
    /// The bands are others than in the frame before.
    pub(super) is_changed: bool,
}

/// Factors for the bands of an envelope.
#[derive(Clone, Copy)]
struct Factors {
    gain: Row,
    noise: Row,
    tone: Row,
    /// Not in an envelope that begins with a sudden sound, which gets no noise and is not smoothed.
    is_steady: bool,
}

impl Factors {
    const NONE: Self = Self {
        gain: [0.0; BANDS],
        noise: [0.0; BANDS],
        tone: [0.0; BANDS],
        is_steady: true,
    };
}

pub(super) struct Channel {
    analysis: Analysis,
    /// The core, first the end of the last frame.
    low: Slots<LOW_BANDS, LOW_ROWS>,
    /// The bands that were made, first those that the last frame made for this one.
    high: Spectrum,
    /// First band that the last frame made, and how many slots of this one belong to it.
    last_start: usize,
    last_slots: usize,
    /// How much of the tones is taken out, for each band of noise.
    whitening: [f32; MAX_NOISE_BANDS],
    last_gains: [Row; SMOOTH],
    last_noises: [Row; SMOOTH],
    noise_place: usize,
    tone_phase: usize,
    /// Bands with a tone at the end of the last frame, one bit for each.
    tones: u64,
    ends_in_transient: bool,
    /// The last frame made no high bands.
    is_new: bool,
}

impl Channel {
    pub(super) fn new() -> Self {
        Self {
            analysis: Analysis::new(),
            low: Slots::SILENCE,
            high: Slots::SILENCE,
            last_start: LOW_BANDS,
            last_slots: 0,
            whitening: [0.0; MAX_NOISE_BANDS],
            last_gains: [[0.0; BANDS]; SMOOTH],
            last_noises: [[0.0; BANDS]; SMOOTH],
            noise_place: 0,
            tone_phase: 0,
            tones: 0,
            ends_in_transient: false,
            is_new: true,
        }
    }

    /// Writes all bands of a frame and of some slots behind it, of which only the lowest bands are complete.
    pub(super) fn run(&mut self, core: &[f32; LINES], frame: Option<Frame<'_>>, out: &mut Spectrum) {
        self.low.keep_last(KEPT);
        // Bands that were made in the last frame have no core there.
        for rows in [&mut self.low.re, &mut self.low.im] {
            for row in &mut rows[..KEPT] {
                row[self.last_start..].fill(0.0);
            }
        }
        self.analysis.run(core, &mut self.low, KEPT);
        self.high.keep_last(TAIL);
        for rows in [&mut self.high.re, &mut self.high.im] {
            rows[TAIL..].as_flattened_mut().fill(0.0);
        }
        let mut start = LOW_BANDS;
        let mut slots = 0..SLOTS;
        if let Some(frame) = frame {
            start = frame.bands.start;
            slots = frame.levels.grid.all_slots();
            self.copy_up(frame);
            self.adjust(frame);
            self.is_new = false;
        } else {
            (self.tones, self.ends_in_transient, self.is_new) = (0, false, true);
        }
        for slot in 0..REACH {
            let start = if slot < self.last_slots { self.last_start } else { start };
            let parts = [
                (&self.low.re, &self.high.re, &mut out.re),
                (&self.low.im, &self.high.im, &mut out.im),
            ];
            for (low, high, out) in parts {
                out[slot][..start].copy_from_slice(&low[slot + AHEAD][..start]);
                out[slot][start..].copy_from_slice(&high[slot][start..]);
            }
        }
        self.last_start = start;
        self.last_slots = slots.end - SLOTS;
    }

    fn copy_up(&mut self, frame: Frame<'_>) {
        let Frame { bands, levels, .. } = frame;
        self.move_whitening(levels, bands.noise.len() - 1);
        let filters = Predictors::of(&self.low);
        let mut noise_band = 0;
        let mut to = bands.start;
        for patch in &bands.patches {
            let from = patch.source..patch.source + patch.count;
            // Of the sample before and the one before that, real and imaginary parts.
            let mut factors = [[0.0; LOW_BANDS]; 4];
            for (index, source) in from.clone().enumerate() {
                while bands.noise.get(noise_band + 1).is_some_and(|&edge| to + index >= edge) {
                    noise_band += 1;
                }
                let amount = self.whitening[noise_band.min(MAX_NOISE_BANDS - 1)];
                for (part, factor) in factors.iter_mut().enumerate() {
                    let amount = if part < 2 { amount } else { amount * amount };
                    factor[index] = filters.0[part][source] * amount;
                }
            }
            for slot in levels.grid.all_slots() {
                let source = |back: usize| {
                    let row = slot + AHEAD - back;
                    (&self.low.re[row][from.clone()], &self.low.im[row][from.clone()])
                };
                let sources = &[source(0), source(1), source(2)];
                let place = to..to + patch.count;
                let out_re = &mut self.high.re[slot][place.clone()];
                let out_im = &mut self.high.im[slot][place];
                let factors = &factors;
                simd::dispatch!(
                    whiten,
                    (
                        sources: &[(&[f32], &[f32]); 3],
                        factors: &[[f32; LOW_BANDS]; 4],
                        out_re: &mut [f32],
                        out_im: &mut [f32]
                    )
                );
            }
            to += patch.count;
        }
    }

    fn move_whitening(&mut self, levels: &Levels, count: usize) {
        /// None, a little, more and much.
        const AMOUNTS: [f32; 4] = [0.0, 0.75, 0.9, 0.98];
        /// Between none and a little.
        const HALFWAY: f32 = 0.6;
        const LEAST: f32 = 1.0 / 64.0;
        let [now, before] = &levels.whitening;
        for ((amount, now), before) in self.whitening.iter_mut().zip(now).zip(before).take(count) {
            let wanted = if now + before == 1 {
                HALFWAY
            } else {
                AMOUNTS[usize::from(now & 3)]
            };
            let speed = if wanted < *amount { 0.75 } else { 0.90625 };
            let next = speed * wanted + (1.0 - speed) * *amount;
            *amount = if next < LEAST { 0.0 } else { next };
        }
    }

    /// Brings the copies to their levels and adds noise and tones.
    fn adjust(&mut self, frame: Frame<'_>) {
        let Frame {
            header, bands, levels, ..
        } = frame;
        let grid = &levels.grid;
        let mut all = [Factors::NONE; MAX_ENVELOPES];
        let mut tones = self.tones;
        for (envelope, factors) in all.iter_mut().enumerate().take(grid.envelopes) {
            factors.is_steady = grid.transient != Some(envelope) && !(envelope == 0 && self.ends_in_transient);
            // A new tone begins with the sudden sound, one that was there goes on.
            let may_begin = grid.transient.is_none_or(|transient| envelope >= transient);
            tones = 0;
            for (has_tone, edges) in levels.tones.0.iter().zip(bands.envelope(true).windows(2)) {
                let middle = 1 << usize::midpoint(edges[0], edges[1]);
                if *has_tone && (may_begin || self.tones & middle != 0) {
                    tones |= middle;
                }
            }
            self.find_factors(frame, envelope, tones, factors);
        }
        self.tones = tones;
        self.ends_in_transient = grid.transient == Some(grid.envelopes);

        if frame.is_changed || self.is_new {
            self.last_gains = [all[0].gain; SMOOTH];
            self.last_noises = [all[0].noise; SMOOTH];
        }
        if frame.is_changed {
            self.noise_place = 0;
        }

        let slots = grid.all_slots();
        let mut gains = [[0.0; BANDS]; SMOOTH + REACH];
        let mut noises = gains;
        gains[slots.start..slots.start + SMOOTH].copy_from_slice(&self.last_gains);
        noises[slots.start..slots.start + SMOOTH].copy_from_slice(&self.last_noises);
        let envelopes = all.iter().enumerate().take(grid.envelopes);
        for (envelope, factors) in envelopes.clone() {
            for slot in grid.slots(envelope) {
                gains[SMOOTH + slot] = factors.gain;
                noises[SMOOTH + slot] = factors.noise;
            }
        }
        self.last_gains.copy_from_slice(&gains[slots.end..slots.end + SMOOTH]);
        self.last_noises.copy_from_slice(&noises[slots.end..slots.end + SMOOTH]);

        let made = bands.start..bands.end;
        for (envelope, factors) in envelopes {
            for slot in grid.slots(envelope) {
                let is_smooth = header.is_smooth && factors.is_steady;
                let (gain, noise) = if is_smooth {
                    (
                        smooth(&gains[slot..=slot + SMOOTH]),
                        smooth(&noises[slot..=slot + SMOOTH]),
                    )
                } else {
                    (factors.gain, factors.noise)
                };
                let (re, im) = (&mut self.high.re[slot], &mut self.high.im[slot]);
                for band in made.clone() {
                    re[band] *= gain[band];
                    im[band] *= gain[band];
                }
                if factors.is_steady {
                    for band in made.clone() {
                        if factors.tone[band] == 0.0 {
                            let [noise_re, noise_im] = NOISE[(self.noise_place + band - made.start + 1) % NOISE.len()];
                            re[band] += noise[band] * noise_re;
                            im[band] += noise[band] * noise_im;
                        }
                    }
                }
                // Tones turn by a quarter in every slot, those of odd bands backwards.
                let part = if self.tone_phase.is_multiple_of(2) { re } else { im };
                for band in made.clone() {
                    let is_backwards = self.tone_phase % 2 == 1 && band % 2 == 1;
                    let is_negative = is_backwards != (self.tone_phase >= 2);
                    part[band] += if is_negative {
                        -factors.tone[band]
                    } else {
                        factors.tone[band]
                    };
                }
                self.tone_phase = (self.tone_phase + 1) % 4;
                self.noise_place = (self.noise_place + made.len()) % NOISE.len();
            }
        }
    }

    fn find_factors(&self, frame: Frame<'_>, envelope: usize, tones: u64, out: &mut Factors) {
        /// As amplitudes: -3, 0 and 3 dB, and no limit.
        const LIMITS: [f32; 4] = [0.707_95, 1.0, 1.412_54, 1e10];
        const MOST_GAIN: f32 = 1e5;
        /// 4 dB
        const MOST_BOOST: f32 = 1.584_893_2;
        let Frame {
            header, bands, levels, ..
        } = frame;
        let slots = levels.grid.slots(envelope);
        let edges = bands.envelope(levels.grid.is_fine[envelope]);

        // Energies that are there.
        let mut found = [0.0; BANDS];
        let count = slots.len() as f32;
        for (re, im) in self.high.re[slots.clone()].iter().zip(&self.high.im[slots]) {
            for ((sum, re), im) in found.iter_mut().zip(re).zip(im) {
                *sum += re * re + im * im;
            }
        }
        for energy in &mut found {
            *energy /= count;
        }

        // Energies that are wanted, how much of them is noise, and whether a tone is in the band of the envelope.
        let mut wanted = [0.0; BANDS];
        let mut ratios = [0.0; BANDS];
        let mut is_tonal = [false; BANDS];
        for (edges, energy) in edges.windows(2).zip(&levels.energies[envelope].0) {
            let range = edges[0]..edges[1];
            if !header.is_interpolated {
                let mean = found[range.clone()].iter().sum::<f32>() / range.len() as f32;
                found[range.clone()].fill(mean);
            }
            wanted[range.clone()].fill(*energy);
            let has_tone = range.clone().any(|band| tones >> band & 1 == 1);
            is_tonal[range].fill(has_tone);
        }
        let noise = &levels.noise_ratios[levels.grid.noise_of(envelope)];
        for (edges, ratio) in bands.noise.windows(2).zip(noise) {
            ratios[edges[0]..edges[1]].fill(*ratio);
        }

        for edges in bands.limiter.windows(2) {
            let range = edges[0]..edges[1];
            let sum = |values: &Row| TINY + values[range.clone()].iter().sum::<f32>();
            let sum_wanted = sum(&wanted);
            let most = (LIMITS[header.limiter_gain] * (sum_wanted / sum(&found)).sqrt()).min(MOST_GAIN);
            let mut reached = TINY;
            for band in range.clone() {
                let sound = wanted[band] / (1.0 + ratios[band]);
                let noise = sound * ratios[band];
                let energy = if is_tonal[band] {
                    noise
                } else if out.is_steady {
                    sound
                } else {
                    wanted[band]
                };
                let gain = (energy / (1.0 + found[band])).sqrt();
                let limited = gain.min(most);
                let share = if gain > most { most / gain } else { 1.0 };
                let tone = if tones >> band & 1 == 1 { sound.sqrt() } else { 0.0 };
                (out.gain[band], out.noise[band], out.tone[band]) = (limited, noise.sqrt() * share, tone);
                reached += found[band] * limited * limited + tone * tone;
                if out.is_steady && tone == 0.0 {
                    reached += out.noise[band] * out.noise[band];
                }
            }
            // What the limit took away is given back to all bands.
            let boost = (sum_wanted / reached).sqrt().min(MOST_BOOST);
            for values in [&mut out.gain, &mut out.noise, &mut out.tone] {
                for value in &mut values[range.clone()] {
                    *value *= boost;
                }
            }
        }
    }
}

/// Copies bands and takes out what follows from the two slots before. `sources` begin with the current slot.
#[inline(always)]
fn whiten(sources: &[(&[f32], &[f32]); 3], factors: &[[f32; LOW_BANDS]; 4], out_re: &mut [f32], out_im: &mut [f32]) {
    let count = out_re.len();
    let out_im = &mut out_im[..count];
    let [(re, im), (re1, im1), (re2, im2)] = *sources;
    let (re, re1, re2) = (&re[..count], &re1[..count], &re2[..count]);
    let (im, im1, im2) = (&im[..count], &im1[..count], &im2[..count]);
    let [a_re, a_im, b_re, b_im] = factors;
    let (a_re, a_im) = (&a_re[..count], &a_im[..count]);
    let (b_re, b_im) = (&b_re[..count], &b_im[..count]);
    for index in 0..count {
        out_re[index] = re[index]
            + (a_re[index] * re1[index] - a_im[index] * im1[index])
            + (b_re[index] * re2[index] - b_im[index] * im2[index]);
        out_im[index] = im[index]
            + (a_re[index] * im1[index] + a_im[index] * re1[index])
            + (b_re[index] * im2[index] + b_im[index] * re2[index]);
    }
}

/// The mean of some slots, of which the last one is the current one.
fn smooth(rows: &[Row]) -> Row {
    let mut mean = [0.0; BANDS];
    for (row, weight) in rows.iter().rev().zip(WEIGHTS) {
        for (mean, value) in mean.iter_mut().zip(row) {
            *mean += weight * value;
        }
    }
    mean
}

/// For every band of the core how it follows from its last two values: real and imaginary parts of both factors.
struct Predictors([[f32; LOW_BANDS]; 4]);

impl Predictors {
    fn of(low: &Slots<LOW_BANDS, LOW_ROWS>) -> Self {
        /// Sums of products of the values `a` and `b` slots back.
        #[derive(Clone, Copy)]
        struct Products {
            re: [f32; LOW_BANDS],
            im: [f32; LOW_BANDS],
        }
        let products = |a: usize, b: usize| {
            let mut sums = Products {
                re: [0.0; LOW_BANDS],
                im: [0.0; LOW_BANDS],
            };
            for slot in AHEAD..LOW_ROWS {
                let (a_re, a_im) = (&low.re[slot - a], &low.im[slot - a]);
                let (b_re, b_im) = (&low.re[slot - b], &low.im[slot - b]);
                for band in 0..LOW_BANDS {
                    sums.re[band] += a_re[band] * b_re[band] + a_im[band] * b_im[band];
                    sums.im[band] += a_im[band] * b_re[band] - a_re[band] * b_im[band];
                }
            }
            sums
        };
        let [p01, p02, p12, p11, p22] = [(0, 1), (0, 2), (1, 2), (1, 1), (2, 2)].map(|(a, b)| products(a, b));
        let mut factors = [[0.0; LOW_BANDS]; 4];
        for band in 0..LOW_BANDS {
            let get = |products: &Products| (f64::from(products.re[band]), f64::from(products.im[band]));
            let found = solve([get(&p01), get(&p02), get(&p12)], [get(&p11).0, get(&p22).0]);
            for (factors, factor) in factors.iter_mut().zip(found) {
                factors[band] = factor as f32;
            }
        }
        Self(factors)
    }
}

/// Finds the factors with the least error.
fn solve([p01, p02, p12]: [(f64, f64); 3], [p11, p22]: [f64; 2]) -> [f64; 4] {
    /// Keeps the determinant of pure tones above 0.
    const RELAXED: f64 = 1.0 + 1e-6;
    /// Square of the largest factor that is believed.
    const MOST: f64 = 16.0;
    let determinant = p22 * p11 - (p12.0 * p12.0 + p12.1 * p12.1) / RELAXED;
    let (mut b_re, mut b_im) = (0.0, 0.0);
    if determinant != 0.0 {
        b_re = (p01.0 * p12.0 - p01.1 * p12.1 - p02.0 * p11) / determinant;
        b_im = (p01.0 * p12.1 + p01.1 * p12.0 - p02.1 * p11) / determinant;
    }
    let (mut a_re, mut a_im) = (0.0, 0.0);
    if p11 != 0.0 {
        a_re = -(p01.0 + b_re * p12.0 + b_im * p12.1) / p11;
        a_im = -(p01.1 + b_im * p12.0 - b_re * p12.1) / p11;
    }
    if a_re * a_re + a_im * a_im < MOST && b_re * b_re + b_im * b_im < MOST {
        [a_re, a_im, b_re, b_im]
    } else {
        [0.0; 4]
    }
}
