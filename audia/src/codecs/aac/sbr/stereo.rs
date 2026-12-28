//! Parametric stereo: two channels from one (ISO/IEC 14496-3, 8.6.4), in the version of HE-AAC v2 with 20 bands and without phases.
#![expect(clippy::indexing_slicing, reason = "all lengths are those of the tables")]

use alloc::vec::Vec;
use core::{
    array,
    f64::consts::{PI, SQRT_2},
};

use super::{
    high::{REACH, Spectrum},
    parameters::{Coherences, Intensities, PARAMETER_BANDS, Parameters, Set},
    qmf::{BANDS, SLOTS, Slots},
};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::lazy::LazyLock;

/// Bands of the filter bank that are split further, because hearing is finer there.
const SPLIT_BANDS: usize = 3;
/// Parts of the first one.
const PARTS_OF_FIRST: usize = 6;
/// Parts of all of them.
const PARTS: usize = 10;
const HYBRID_BANDS: usize = PARTS + BANDS - SPLIT_BANDS;
const TAPS: usize = 13;
/// Slots in front of the current one that the filters of the parts need, and as many behind it.
const HISTORY: usize = TAPS / 2;
const _: () = assert!(SLOTS + HISTORY <= REACH);

/// Bands whose echo comes from all-pass filters; the others are only delayed.
const FILTERED: usize = 30;
const FILTER_DELAY: usize = 2;
/// Up to this band the delay is long.
const LONG_DELAYED: usize = 42;
const LONG_DELAY: usize = 14;
const LINKS: usize = 3;
/// Delays of the links are 3, 4 and 5 slots.
const FIRST_LINK_DELAY: usize = 3;
const LINK_ROWS: usize = FIRST_LINK_DELAY + LINKS - 1;

type Rows<const ROWS: usize> = Slots<HYBRID_BANDS, ROWS>;

struct Tables {
    /// Filters of the parts of the first band, real and imaginary parts.
    parts: [[[f32; 2]; TAPS]; PARTS_OF_FIRST],
    /// The band of the parameters for each band.
    parameter: [usize; HYBRID_BANDS],
    /// Turns in front of the all-pass filters and inside of their links.
    turn: Slots<FILTERED, 1>,
    link_turns: Slots<FILTERED, LINKS>,
    link_gains: [[f32; FILTERED]; LINKS],
}

impl Tables {
    fn get() -> &'static Self {
        static TABLES: LazyLock<Tables> = LazyLock::new(Tables::new);
        &TABLES
    }

    fn new() -> Self {
        /// Half of the filter that is turned to the frequencies of the parts.
        const PROTOTYPE: [f64; HISTORY + 1] = [
            0.007_460_829_498_12,
            0.022_704_209_498_25,
            0.045_468_659_304_73,
            0.072_661_139_295_91,
            0.098_851_085_752_64,
            0.117_937_105_672_17,
            0.125,
        ];
        /// Eight parts, of which some are joined.
        const JOINED: [&[usize]; PARTS_OF_FIRST] = [&[6], &[7], &[0], &[1], &[2, 5], &[3, 4]];
        const PARAMETER_OF_PART: [usize; PARTS] = [1, 0, 0, 1, 2, 3, 4, 5, 6, 7];
        /// Where the next bands of the parameters begin.
        const EDGES: [usize; 11] = [11, 12, 13, 14, 15, 16, 18, 21, 25, 30, 42];
        const TURN: f64 = 0.39;
        const LINK_TURNS: [f64; LINKS] = [0.43, 0.75, 0.347];
        const LINK_GAINS: [f64; LINKS] = [0.651_439_057_531_06, 0.564_718_122_007_76, 0.489_541_659_556_95];
        const FADE_START: usize = 10;
        const FADE: f64 = 0.05;
        /// In widths of a band of the filter bank.
        const CENTERS: [f64; PARTS] = [-0.375, -0.125, 0.125, 0.375, 0.625, 0.875, 1.25, 1.75, 2.25, 2.75];

        let center = |band: usize| {
            let above = band as f64 - (PARTS - SPLIT_BANDS) as f64 + 0.5;
            CENTERS.get(band).copied().unwrap_or(above)
        };
        let turns =
            |amount: f64, function: fn(f64) -> f64| array::from_fn(|band| function(-PI * amount * center(band)) as f32);
        let tap = |part: usize, tap: usize| {
            let weight = PROTOTYPE[tap.min(TAPS - 1 - tap)];
            let angle = |part: usize| -PI / 4.0 * (part as f64 + 0.5) * (tap as f64 - HISTORY as f64);
            let sum = |function: fn(f64) -> f64| {
                let parts = JOINED[part].iter();
                parts.map(|&part| weight * function(angle(part))).sum::<f64>() as f32
            };
            [sum(f64::cos), sum(f64::sin)]
        };
        Self {
            parts: array::from_fn(|part| array::from_fn(|index| tap(part, index))),
            parameter: array::from_fn(|band| {
                let above = PARTS - SPLIT_BANDS + 1 + EDGES.partition_point(|&edge| edge <= band);
                PARAMETER_OF_PART.get(band).copied().unwrap_or(above)
            }),
            turn: Slots {
                re: [turns(TURN, f64::cos)],
                im: [turns(TURN, f64::sin)],
            },
            link_turns: Slots {
                re: LINK_TURNS.map(|amount| turns(amount, f64::cos)),
                im: LINK_TURNS.map(|amount| turns(amount, f64::sin)),
            },
            link_gains: LINK_GAINS.map(|gain| {
                array::from_fn(|band| (gain * (1.0 - FADE * band.saturating_sub(FADE_START) as f64)) as f32)
            }),
        }
    }
}

/// Shares of the sound and of its echo in the left and in the right channel.
type Mix = [f32; 4];

struct MixTables {
    /// For each step of the intensity, coarse ones first, and each coherence.
    by_rotation: Vec<[Mix; Coherences::COUNT]>,
    by_components: Vec<[Mix; Coherences::COUNT]>,
}

impl MixTables {
    fn new() -> Self {
        const COHERENCES: [f64; Coherences::COUNT] = [1.0, 0.937, 0.841_18, 0.600_92, 0.367_64, 0.0, -0.589, -1.0];
        let all = |mix: fn(f64, f64) -> [f64; 4]| {
            let steps = Intensities::all_decibels();
            steps
                .map(|decibels| {
                    let ratio = 10_f64.powf(decibels / 20.0);
                    COHERENCES.map(|coherence| mix(ratio, coherence).map(|share| share as f32))
                })
                .collect()
        };
        Self {
            by_rotation: all(rotated),
            by_components: all(from_components),
        }
    }

    fn get(set: &Set) -> &'static [[Mix; Coherences::COUNT]] {
        static TABLES: LazyLock<MixTables> = LazyLock::new(MixTables::new);
        if set.is_from_components {
            &TABLES.by_components
        } else {
            &TABLES.by_rotation
        }
    }
}

/// `ratio` is that of the left channel to the right one.
fn rotated(ratio: f64, coherence: f64) -> [f64; 4] {
    let right = SQRT_2 / ratio.hypot(1.0);
    let left = ratio * right;
    let spread = coherence.acos() / 2.0;
    let center = spread * (right - left) / SQRT_2;
    [
        left * (center + spread).cos(),
        right * (center - spread).cos(),
        left * (center + spread).sin(),
        right * (center - spread).sin(),
    ]
}

fn from_components(ratio: f64, coherence: f64) -> [f64; 4] {
    const LEAST_COHERENCE: f64 = 0.05;
    let coherence = coherence.max(LEAST_COHERENCE);
    let angle = (2.0 * ratio * coherence).atan2(ratio * ratio - 1.0) / 2.0;
    let shape = 4.0 * (coherence * coherence - 1.0) / (ratio + 1.0 / ratio).powi(2);
    let shape = (1.0 + shape).sqrt();
    let share = ((1.0 - shape) / (1.0 + shape)).sqrt().atan();
    [
        SQRT_2 * angle.cos() * share.cos(),
        SQRT_2 * angle.sin() * share.cos(),
        -SQRT_2 * angle.sin() * share.sin(),
        SQRT_2 * angle.cos() * share.sin(),
    ]
}

/// Holds the echo back when a sound ends suddenly.
#[derive(Clone, Copy, Default)]
struct Ducker {
    peak: f32,
    /// Smoothed, as is the difference of the peak to it.
    power: f32,
    excess: f32,
}

impl Ducker {
    fn gain(&mut self, power: f32) -> f32 {
        const DECAY: f32 = 0.765_928_3;
        const SPEED: f32 = 0.25;
        const STRENGTH: f32 = 1.5;
        self.peak = (self.peak * DECAY).max(power);
        self.power += SPEED * (power - self.power);
        self.excess += SPEED * (self.peak - power - self.excess);
        let excess = STRENGTH * self.excess;
        if excess > self.power { self.power / excess } else { 1.0 }
    }
}

pub(super) struct Stereo {
    /// Shares at the end of the last frame.
    mix: [Mix; PARAMETER_BANDS],
    /// Lowest bands in the last slots of the frame before.
    last: Slots<SPLIT_BANDS, HISTORY>,
    /// The sound with its last slots in front, then its echo.
    sound: Rows<{ LONG_DELAY + SLOTS }>,
    echo: Rows<SLOTS>,
    links: [Slots<FILTERED, { LINK_ROWS + SLOTS }>; LINKS],
    duckers: [Ducker; PARAMETER_BANDS],
}

impl Stereo {
    /// Both channels are the same and there is no echo.
    #[expect(clippy::large_stack_arrays, reason = "it goes into a box")]
    pub(super) const EQUAL: Self = Self {
        mix: [[1.0, 1.0, 0.0, 0.0]; PARAMETER_BANDS],
        last: Slots::SILENCE,
        sound: Slots::SILENCE,
        echo: Slots::SILENCE,
        links: [const { Slots::SILENCE }; LINKS],
        duckers: [Ducker {
            peak: 0.0,
            power: 0.0,
            excess: 0.0,
        }; PARAMETER_BANDS],
    };

    /// Makes the left channel of what it holds, and the right one.
    pub(super) fn run(&mut self, parameters: &Parameters, left: &mut Spectrum, right: &mut Spectrum) {
        let tables = Tables::get();
        self.split(tables, left);
        self.make_echo(tables);
        self.mix(tables, parameters, left, right);
    }

    fn split(&mut self, tables: &Tables, spectrum: &Spectrum) {
        self.sound.keep_last(LONG_DELAY);
        let mut line = Slots::<SPLIT_BANDS, { HISTORY + REACH }>::SILENCE;
        let rows = [
            (&mut line.re, &mut self.last.re, &spectrum.re),
            (&mut line.im, &mut self.last.im, &spectrum.im),
        ];
        for (line, last, rows) in rows {
            line[..HISTORY].copy_from_slice(&*last);
            for (to, from) in line[HISTORY..].iter_mut().zip(rows) {
                to.copy_from_slice(&from[..SPLIT_BANDS]);
            }
            last.copy_from_slice(&line[SLOTS..SLOTS + HISTORY]);
        }
        for slot in 0..SLOTS {
            let (re, im) = (
                &mut self.sound.re[LONG_DELAY + slot],
                &mut self.sound.im[LONG_DELAY + slot],
            );
            let window = slot..slot + TAPS;
            for (part, taps) in tables.parts.iter().enumerate() {
                let (mut sum_re, mut sum_im) = (0.0, 0.0);
                for ((x, y), [cos, sin]) in line.re[window.clone()].iter().zip(&line.im[window.clone()]).zip(taps) {
                    sum_re += x[0] * cos - y[0] * sin;
                    sum_im += x[0] * sin + y[0] * cos;
                }
                (re[part], im[part]) = (sum_re, sum_im);
            }
            for (line, out) in [(&line.re, &mut *re), (&line.im, &mut *im)] {
                let line = &line[window.clone()];
                (out[7], out[6]) = halves(line, 1);
                (out[8], out[9]) = halves(line, 2);
            }
            re[PARTS..].copy_from_slice(&spectrum.re[slot][SPLIT_BANDS..]);
            im[PARTS..].copy_from_slice(&spectrum.im[slot][SPLIT_BANDS..]);
        }
    }

    /// The sound delayed and spread in time, so that both channels can differ.
    fn make_echo(&mut self, tables: &Tables) {
        for link in &mut self.links {
            link.keep_last(LINK_ROWS);
        }
        for slot in 0..SLOTS {
            let now = LONG_DELAY + slot;
            let (echo_re, echo_im) = (&mut self.echo.re[slot], &mut self.echo.im[slot]);
            let mut powers = [0.0; PARAMETER_BANDS];
            let (sound_re, sound_im) = (&self.sound.re, &self.sound.im);
            for ((re, im), &parameter) in sound_re[now].iter().zip(&sound_im[now]).zip(&tables.parameter) {
                powers[parameter] += re * re + im * im;
            }

            for (sound, echo) in [(sound_re, &mut *echo_re), (sound_im, &mut *echo_im)] {
                echo[FILTERED..LONG_DELAYED].copy_from_slice(&sound[now - LONG_DELAY][FILTERED..LONG_DELAYED]);
                echo[LONG_DELAYED..].copy_from_slice(&sound[now - 1][LONG_DELAYED..]);
                echo[..FILTERED].copy_from_slice(&sound[now - FILTER_DELAY][..FILTERED]);
            }
            for band in 0..FILTERED {
                let (cos, sin) = (tables.turn.re[0][band], tables.turn.im[0][band]);
                let (re, im) = (echo_re[band], echo_im[band]);
                (echo_re[band], echo_im[band]) = (re * cos - im * sin, re * sin + im * cos);
            }
            for (index, link) in self.links.iter_mut().enumerate() {
                let to = LINK_ROWS + slot;
                let from = to - FIRST_LINK_DELAY - index;
                let (from_re, from_im) = (link.re[from], link.im[from]);
                let (cos, sin) = (&tables.link_turns.re[index], &tables.link_turns.im[index]);
                let gain = &tables.link_gains[index];
                let (to_re, to_im) = (&mut link.re[to], &mut link.im[to]);
                for band in 0..FILTERED {
                    let (re, im) = (echo_re[band], echo_im[band]);
                    let out_re = from_re[band] * cos[band] - from_im[band] * sin[band] - gain[band] * re;
                    let out_im = from_re[band] * sin[band] + from_im[band] * cos[band] - gain[band] * im;
                    to_re[band] = re + gain[band] * out_re;
                    to_im[band] = im + gain[band] * out_im;
                    (echo_re[band], echo_im[band]) = (out_re, out_im);
                }
            }

            let mut gains = powers;
            for (gain, ducker) in gains.iter_mut().zip(&mut self.duckers) {
                *gain = ducker.gain(*gain);
            }
            for ((re, im), &parameter) in echo_re.iter_mut().zip(echo_im).zip(&tables.parameter) {
                *re *= gains[parameter];
                *im *= gains[parameter];
            }
        }
    }

    /// The shares move in straight lines from one set of parameters to the next.
    fn mix(&mut self, tables: &Tables, parameters: &Parameters, left: &mut Spectrum, right: &mut Spectrum) {
        let mut start = 0;
        for set in parameters.sets() {
            let mixes = MixTables::get(set);
            let next: [Mix; PARAMETER_BANDS] =
                array::from_fn(|band| mixes[set.intensities[band]][set.coherences[band]]);
            let len = (set.end - start) as f32;
            let of_bands = |share: usize| -> [[f32; HYBRID_BANDS]; 2] {
                let first = tables.parameter.map(|band| self.mix[band][share]);
                let step = tables
                    .parameter
                    .map(|band| (next[band][share] - self.mix[band][share]) / len);
                [first, step]
            };
            let shares: [_; 4] = array::from_fn(of_bands);
            for slot in start..set.end {
                let time = (slot - start + 1) as f32;
                let now = LONG_DELAY + slot;
                let channels = [(0, 2, &mut *left), (1, 3, &mut *right)];
                for (of_sound, of_echo, out) in channels {
                    let ([sound_share, sound_step], [echo_share, echo_step]) = (&shares[of_sound], &shares[of_echo]);
                    let parts = [
                        (&self.sound.re[now], &self.echo.re[slot], &mut out.re[slot]),
                        (&self.sound.im[now], &self.echo.im[slot], &mut out.im[slot]),
                    ];
                    for (sound, echo, out) in parts {
                        let mut row = [0.0; HYBRID_BANDS];
                        for band in 0..HYBRID_BANDS {
                            row[band] = (sound_share[band] + time * sound_step[band]) * sound[band]
                                + (echo_share[band] + time * echo_step[band]) * echo[band];
                        }
                        out[0] = row[..PARTS_OF_FIRST].iter().sum();
                        out[1] = row[6] + row[7];
                        out[2] = row[8] + row[9];
                        out[SPLIT_BANDS..].copy_from_slice(&row[PARTS..]);
                    }
                }
            }
            self.mix = next;
            start = set.end;
        }
    }
}

/// Splits a band into two: the sum and the difference of what an even and an odd filter give.
fn halves(line: &[[f32; SPLIT_BANDS]], band: usize) -> (f32, f32) {
    const ODD: [f32; 3] = [0.018_994_875, -0.072_931_39, 0.305_966_3];
    let pair = |index: usize| line[index][band] + line[TAPS - 1 - index][band];
    let even = line[HISTORY][band] / 2.0;
    let odd = ODD[0] * pair(1) + ODD[1] * pair(3) + ODD[2] * pair(5);
    (even + odd, even - odd)
}
