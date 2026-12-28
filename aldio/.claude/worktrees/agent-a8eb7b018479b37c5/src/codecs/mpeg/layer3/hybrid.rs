//! From the lines of the spectrum to the samples of the 32 bands.

#![expect(clippy::indexing_slicing, reason = "all indexes are those of arrays of fixed size")]

use std::f64::consts::PI;

use super::{
    bands::{Blocks, Layout, MIXED_LINES, WINDOWS},
    side_info::Window,
    spectrum::Spectrum,
};
use crate::{
    codecs::mpeg::synthesis::{BANDS, BandSamples},
    lanes::{LANES, Lanes},
    math::{cos, sin},
};

/// Lines of the spectrum in a band, and samples that come out of it.
const LINES: usize = 18;
const HALF: usize = LINES / 2;
const SHORT_LINES: usize = LINES / WINDOWS;
const SHORT_SAMPLES: usize = 2 * SHORT_LINES;
const GROUPS: usize = BANDS / LANES;
const MIXED_BANDS: usize = MIXED_LINES / LINES;

/// Second halves of the transforms of the last granule, which are added to the next one.
#[derive(Debug, Clone)]
pub(super) struct Overlap([[Lanes; LINES]; GROUPS]);

impl Default for Overlap {
    fn default() -> Self {
        Self([[Lanes::ZERO; LINES]; GROUPS])
    }
}

/// Brings lines of short blocks from the order band, window, line into the order line, window. Returns behind which line all are 0.
pub(super) fn reorder(spectrum: &mut Spectrum, layout: &Layout, used: usize) -> usize {
    let mut ordered = [0.0; MAX_SHORT_WIDTH * WINDOWS];
    let mut start = if layout.long == 0 { 0 } else { MIXED_LINES };
    for widths in layout.widths()[layout.long..].as_chunks::<WINDOWS>().0 {
        if start >= used {
            break;
        }
        let width = usize::from(widths[0]);
        let lines = &mut spectrum[start..start + WINDOWS * width];
        let ordered = &mut ordered[..lines.len()];
        for (line, group) in ordered.as_chunks_mut::<WINDOWS>().0.iter_mut().enumerate() {
            *group = [lines[line], lines[width + line], lines[2 * width + line]];
        }
        lines.copy_from_slice(ordered);
        start += lines.len();
    }
    start.max(used)
}

const MAX_SHORT_WIDTH: usize = 66;

/// Undoes the overlap of neighbouring bands. Returns behind which line all are 0.
pub(super) fn reduce_aliases(spectrum: &mut Spectrum, blocks: Blocks, used: usize) -> usize {
    let bands = match blocks {
        Blocks::Long => (used.div_ceil(LINES) + 1).min(BANDS),
        Blocks::Mixed => MIXED_BANDS,
        Blocks::Short => return used,
    };
    for band in 1..bands {
        let (below, above) = spectrum.split_at_mut(band * LINES);
        let below = &mut below[(band - 1) * LINES..];
        for (index, &(cosine, sine)) in BUTTERFLIES.iter().enumerate() {
            let (low, high) = (below[LINES - 1 - index], above[index]);
            below[LINES - 1 - index] = low * cosine - high * sine;
            above[index] = high * cosine + low * sine;
        }
    }
    used.max(bands * LINES)
}

const BUTTERFLIES: [(f32, f32); 8] = {
    const COEFFICIENTS: [f64; 8] = [-0.6, -0.535, -0.33, -0.185, -0.095, -0.041, -0.0142, -0.0037];
    let mut butterflies = [(0.0, 0.0); 8];
    let mut index = 0;
    while index < COEFFICIENTS.len() {
        let c = COEFFICIENTS[index];
        let cosine = 1.0 / square_root(1.0 + c * c);
        butterflies[index] = (cosine as f32, (c * cosine) as f32);
        index += 1;
    }
    butterflies
};

/// By Newton, for numbers near 1.
const fn square_root(value: f64) -> f64 {
    let mut root = 1.0;
    let mut step = 0;
    while step < 10 {
        root = f64::midpoint(root, value / root);
        step += 1;
    }
    root
}

/// Transforms the first `used` lines, the others are 0, and adds the end of the last granule.
pub(super) fn transform(
    spectrum: &Spectrum,
    used: usize,
    (window, is_mixed): (Window, bool),
    overlap: &mut Overlap,
    out: &mut BandSamples,
) {
    let used_groups = used.div_ceil(LINES * LANES);
    for (group, overlap) in overlap.0.iter_mut().enumerate() {
        let samples = if group < used_groups {
            let input = std::array::from_fn(|line| {
                Lanes(std::array::from_fn(|lane| {
                    spectrum[(group * LANES + lane) * LINES + line]
                }))
            });
            let (mut first, mut second) = match window {
                Window::Short => short_blocks(&input),
                Window::Normal | Window::Start | Window::Stop => long_block(&input, window),
            };
            if is_mixed && group == 0 {
                let normal = long_block(&input, Window::Normal);
                (first, second) = (blend(&normal.0, &first), blend(&normal.1, &second));
            }
            let mut samples = first;
            for (sample, end) in samples.iter_mut().zip(std::mem::replace(overlap, second)) {
                *sample = *sample + end;
            }
            samples
        } else {
            std::mem::replace(overlap, [Lanes::ZERO; LINES])
        };
        let bands = &mut out[group * LANES..][..LANES];
        for (lane, band) in bands.iter_mut().enumerate() {
            // Every other band runs backwards in frequency.
            let odd_sign = if lane % 2 == 0 { 1.0 } else { -1.0 };
            for (time, pair) in band[..LINES].as_chunks_mut::<2>().0.iter_mut().enumerate() {
                *pair = [samples[2 * time].0[lane], samples[2 * time + 1].0[lane] * odd_sign];
            }
        }
    }
}

type Block = [Lanes; LINES];

/// The first bands of one block and the rest of another.
fn blend(first: &Block, others: &Block) -> Block {
    std::array::from_fn(|index| {
        let mut lanes = others[index];
        lanes.0[..MIXED_BANDS].copy_from_slice(&first[index].0[..MIXED_BANDS]);
        lanes
    })
}

/// Both halves of a windowed transform of 18 lines.
#[inline(always)]
fn long_block(input: &Block, window: Window) -> (Block, Block) {
    let lines = dct_iv_18(input);
    let weights = &LONG_WINDOWS[window as usize];
    let mut halves = ([Lanes::ZERO; LINES], [Lanes::ZERO; LINES]);
    for index in 0..HALF {
        halves.0[index] = lines[HALF + index] * weights[index];
        halves.0[HALF + index] = -lines[LINES - 1 - index] * weights[HALF + index];
        halves.1[index] = -lines[HALF - 1 - index] * weights[LINES + index];
        halves.1[HALF + index] = -lines[index] * weights[LINES + HALF + index];
    }
    halves
}

/// Three transforms of 6 lines, one after the other in the middle of the time of a long one.
#[inline(always)]
fn short_blocks(input: &Block) -> (Block, Block) {
    let mut samples = [Lanes::ZERO; 2 * LINES];
    for window in 0..WINDOWS {
        let lines: [Lanes; SHORT_LINES] = std::array::from_fn(|index| {
            let row = &SHORT_COSINES[index];
            let term = |line: usize| input[WINDOWS * line + window] * row[line];
            (term(0) + term(1)) + (term(2) + term(3)) + (term(4) + term(5))
        });
        let out = &mut samples[SHORT_LINES * (window + 1)..][..SHORT_SAMPLES];
        for (index, out) in out.iter_mut().enumerate() {
            let value = match index {
                0..3 => lines[index + 3],
                3..9 => -lines[8 - index],
                _ => -lines[index - 9],
            };
            *out = *out + value * SHORT_WINDOW[index];
        }
    }
    let [first, second] = samples.as_chunks().0 else {
        return ([Lanes::ZERO; LINES], [Lanes::ZERO; LINES]);
    };
    (*first, *second)
}

/// Cosine transform of type IV, `X[n]` is the sum of `x[k] * cos(pi / 72 * (2 * n + 1) * (2 * k + 1))`.
#[inline(always)]
fn dct_iv_18(input: &Block) -> Block {
    let weighted = std::array::from_fn(|line| input[line] * PRE_TWIDDLES[line]);
    let mut output = dct_18(&weighted);
    output[0] = output[0] * 0.5;
    for index in 1..LINES {
        output[index] = output[index] - output[index - 1];
    }
    output
}

/// Cosine transform of type II, made of two of half the length.
#[inline(always)]
fn dct_18(input: &Block) -> Block {
    let mut sums = [Lanes::ZERO; HALF];
    let mut differences = [Lanes::ZERO; HALF];
    for index in 0..HALF {
        let (first, last) = (input[index], input[LINES - 1 - index]);
        sums[index] = first + last;
        differences[index] = (first - last) * HALF_SECANTS[index];
    }
    let (even, odd) = (dct_9(&sums), dct_9(&differences));
    let mut output = [Lanes::ZERO; LINES];
    for index in 0..HALF - 1 {
        output[2 * index] = even[index];
        output[2 * index + 1] = odd[index] + odd[index + 1];
    }
    output[LINES - 2] = even[HALF - 1];
    output[LINES - 1] = odd[HALF - 1];
    output
}

/// Cosine transform of type II of 9 values: `X[n]` is the sum of `x[k] * cos(pi / 18 * n * (2 * k + 1))`.
#[inline(always)]
fn dct_9(x: &[Lanes; HALF]) -> [Lanes; HALF] {
    const fn cosine(tens_of_degrees: u32) -> f32 {
        cos(PI / 18.0 * tens_of_degrees as f64) as f32
    }
    const C1: f32 = cosine(1);
    const C2: f32 = cosine(2);
    const C3: f32 = cosine(3);
    const C4: f32 = cosine(4);
    const C5: f32 = cosine(5);
    const C7: f32 = cosine(7);
    const C8: f32 = cosine(8);

    let middle = x[4];
    let [a0, a1, a2, a3]: [Lanes; 4] = std::array::from_fn(|k| x[k] + x[8 - k]);
    let [b0, b1, b2, b3]: [Lanes; 4] = std::array::from_fn(|k| x[k] - x[8 - k]);
    let outer = a0 + a2 + a3;
    let inner = a1 + middle;
    let half = a1 * 0.5;
    let b1 = b1 * C3;
    [
        outer + inner,
        b0 * C1 + b1 + b2 * C5 + b3 * C7,
        a0 * C2 + half - a2 * C8 - a3 * C4 - middle,
        (b0 - b2 - b3) * C3,
        a0 * C4 - half - a2 * C2 + a3 * C8 + middle,
        b0 * C5 - b1 - b2 * C7 + b3 * C1,
        outer * 0.5 - inner,
        b0 * C7 - b1 + b2 * C1 - b3 * C5,
        a0 * C8 - half + a2 * C4 - a3 * C2 + middle,
    ]
}

const PRE_TWIDDLES: [f32; LINES] = {
    let mut twiddles = [0.0; LINES];
    let mut index = 0;
    while index < LINES {
        twiddles[index] = (2.0 * cos(PI * (2 * index + 1) as f64 / 72.0)) as f32;
        index += 1;
    }
    twiddles
};

const HALF_SECANTS: [f32; HALF] = {
    let mut factors = [0.0; HALF];
    let mut index = 0;
    while index < HALF {
        factors[index] = (0.5 / cos(PI * (2 * index + 1) as f64 / 36.0)) as f32;
        index += 1;
    }
    factors
};

const SHORT_COSINES: [[f32; SHORT_LINES]; SHORT_LINES] = {
    let mut rows = [[0.0; SHORT_LINES]; SHORT_LINES];
    let mut place = 0;
    while place < SHORT_LINES * SHORT_LINES {
        let (n, k) = (place / SHORT_LINES, place % SHORT_LINES);
        rows[n][k] = cos(PI / 24.0 * ((2 * n + 1) * (2 * k + 1)) as f64) as f32;
        place += 1;
    }
    rows
};

const fn sine_window<const LEN: usize>() -> [f32; LEN] {
    let mut window = [0.0; LEN];
    let mut index = 0;
    while index < LEN {
        window[index] = sin(PI / LEN as f64 * (index as f64 + 0.5)) as f32;
        index += 1;
    }
    window
}

const SHORT_WINDOW: [f32; SHORT_SAMPLES] = sine_window();

/// By [`Window`]. Next to short blocks the slope is that of a short window.
static LONG_WINDOWS: [[f32; 2 * LINES]; 4] = {
    const NORMAL: [f32; 2 * LINES] = sine_window();
    let mut start = NORMAL;
    let mut stop = NORMAL;
    let mut index = 0;
    while index < SHORT_LINES {
        start[LINES + index] = 1.0;
        start[LINES + SHORT_LINES + index] = SHORT_WINDOW[SHORT_LINES + index];
        start[LINES + 2 * SHORT_LINES + index] = 0.0;
        stop[index] = 0.0;
        stop[SHORT_LINES + index] = SHORT_WINDOW[index];
        stop[2 * SHORT_LINES + index] = 1.0;
        index += 1;
    }
    [NORMAL, start, NORMAL, stop]
};

#[cfg(test)]
mod tests {
    use super::*;

    fn noise() -> [f32; 576] {
        let mut state = 7_u32;
        std::array::from_fn(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state as i32 as f32 / 2_f32.powi(31)
        })
    }

    /// The formula of the specification for `n` samples from half as many lines.
    fn inverse_mdct(lines: &[f64]) -> Vec<f64> {
        let n = 2 * lines.len();
        let angle = |i: usize, k: usize| PI / (2 * n) as f64 * ((2 * i + 1 + n / 2) * (2 * k + 1)) as f64;
        (0..n)
            .map(|i| lines.iter().enumerate().map(|(k, line)| line * angle(i, k).cos()).sum())
            .collect()
    }

    fn check(window: Window, is_mixed: bool) {
        let spectrum = noise();
        let mut overlap = Overlap::default();
        let mut out = crate::codecs::mpeg::synthesis::SILENT_BANDS;
        transform(&spectrum, 576, (window, is_mixed), &mut overlap, &mut out);
        let first = out;
        transform(&[0.0; 576], 0, (window, is_mixed), &mut overlap, &mut out);
        for band in 0..BANDS {
            let lines: Vec<f64> = spectrum[band * 18..][..18]
                .iter()
                .map(|&line| f64::from(line))
                .collect();
            let window = if is_mixed && band < 2 { Window::Normal } else { window };
            let mut expected = vec![0.0; 36];
            if window == Window::Short {
                for part in 0..3 {
                    let lines: Vec<f64> = lines.iter().skip(part).step_by(3).copied().collect();
                    for (index, value) in inverse_mdct(&lines).into_iter().enumerate() {
                        expected[6 + 6 * part + index] += value * f64::from(SHORT_WINDOW[index]);
                    }
                }
            } else {
                for (index, value) in inverse_mdct(&lines).into_iter().enumerate() {
                    expected[index] = value * f64::from(LONG_WINDOWS[window as usize][index]);
                }
            }
            for (index, expected) in expected.into_iter().enumerate() {
                let found = if index < 18 {
                    first[band][index]
                } else {
                    out[band][index - 18]
                };
                let sign = if band % 2 == 1 && index % 2 == 1 { -1.0 } else { 1.0 };
                let error = f64::from(found) * sign - expected;
                assert!(
                    error.abs() < 1e-5,
                    "{window:?} band {band} sample {index}: {found} {expected}"
                );
            }
        }
    }

    #[test]
    fn follows_the_specification() {
        for window in [Window::Normal, Window::Start, Window::Stop] {
            check(window, false);
            check(window, true);
        }
        check(Window::Short, false);
        check(Window::Short, true);
    }
}
