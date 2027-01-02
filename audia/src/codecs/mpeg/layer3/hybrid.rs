//! From the lines of the spectrum to the samples of the 32 bands.

#![expect(clippy::indexing_slicing, reason = "all indexes are those of arrays of fixed size")]

use core::f64::consts::PI;

use super::{
    bands::{Blocks, Layout, MIXED_LINES, WINDOWS},
    side_info::Window,
    spectrum::Spectrum,
};
use crate::{
    codecs::synthesis::{BANDS, BandSamples},
    math::{cos, sin},
    simd::{self, Vectors},
};

/// Lines of the spectrum in a band, and samples that come out of it.
const LINES: usize = 18;
const HALF: usize = LINES / 2;
const SHORT_LINES: usize = LINES / WINDOWS;
const SHORT_SAMPLES: usize = 2 * SHORT_LINES;
/// Bands that are brought from one order into the other at once.
const COLUMNS: usize = 8;
const MIXED_BANDS: usize = MIXED_LINES / LINES;

/// Second halves of the transforms of the last granule, which are added to the next one, by sample and band.
#[derive(Debug, Clone)]
pub(super) struct Overlap([[f32; BANDS]; LINES]);

impl Default for Overlap {
    fn default() -> Self {
        Self([[0.0; BANDS]; LINES])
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
    window: (Window, bool),
    overlap: &mut Overlap,
    out: &mut BandSamples,
) {
    simd::dispatch!(
        transform_with,
        vectors,
        (spectrum: &Spectrum, used: usize, window: (Window, bool), overlap: &mut Overlap, out: &mut BandSamples)
    );
}

#[inline(always)]
fn transform_with<V: Vectors>(
    vectors: V,
    spectrum: &Spectrum,
    used: usize,
    (window, is_mixed): (Window, bool),
    overlap: &mut Overlap,
    out: &mut BandSamples,
) {
    let used_bands = used.div_ceil(LINES).next_multiple_of(COLUMNS);
    let mut samples = [[0.0; BANDS]; LINES];
    let lines = by_line(vectors, spectrum, used_bands);
    for first_band in (0..used_bands).step_by(V::COUNT) {
        let mut input = [vectors.splat(0.0); LINES];
        for (input, line) in input.iter_mut().zip(&lines) {
            *input = vectors.load_at(line, first_band);
        }
        let (first, mut second) = match window {
            Window::Short => short_blocks(vectors, &input),
            Window::Normal | Window::Start | Window::Stop => long_block(vectors, &input, window),
        };
        for ((sample, first), end) in samples.iter_mut().zip(first).zip(&overlap.0) {
            vectors.store_at(first + vectors.load_at(end, first_band), sample, first_band);
        }
        if is_mixed && first_band == 0 {
            let (first, normal) = long_block(vectors, &input, Window::Normal);
            for (index, sample) in samples.iter_mut().enumerate() {
                let mut mixed = [0.0; COLUMNS];
                vectors.store(first[index] + vectors.load(&overlap.0[index]), &mut mixed);
                sample[..MIXED_BANDS].copy_from_slice(&mixed[..MIXED_BANDS]);
                let mut lanes = [0.0; COLUMNS];
                vectors.store(second[index], &mut mixed);
                vectors.store(normal[index], &mut lanes);
                mixed[..MIXED_BANDS].copy_from_slice(&lanes[..MIXED_BANDS]);
                second[index] = vectors.load(&mixed);
            }
        }
        for (end, second) in overlap.0.iter_mut().zip(second) {
            vectors.store_at(second, end, first_band);
        }
    }
    for (sample, end) in samples.iter_mut().zip(&mut overlap.0) {
        sample[used_bands..].copy_from_slice(&end[used_bands..]);
        end[used_bands..].fill(0.0);
    }
    by_band(vectors, &samples, out);
}

/// The lines of the spectrum in the order line, band.
#[inline(always)]
fn by_line<V: Vectors>(vectors: V, spectrum: &Spectrum, bands: usize) -> [[f32; BANDS]; LINES] {
    const WHOLE: usize = LINES / COLUMNS * COLUMNS;
    let mut lines = [[0.0; BANDS]; LINES];
    for first_band in (0..bands).step_by(COLUMNS) {
        let bands = &spectrum[first_band * LINES..][..COLUMNS * LINES];
        for start in (0..WHOLE).step_by(V::COUNT) {
            let mut columns = [vectors.splat(0.0); COLUMNS];
            for (column, band) in columns.iter_mut().zip(bands.as_chunks::<LINES>().0) {
                *column = vectors.load_at(band, start);
            }
            let mut rows = [[0.0; COLUMNS]; COLUMNS];
            vectors.store_columns(columns, &mut rows);
            for (line, row) in lines[start..start + V::COUNT].iter_mut().zip(rows) {
                line[first_band..first_band + COLUMNS].copy_from_slice(&row);
            }
        }
        for (rest, line) in lines[WHOLE..].iter_mut().enumerate() {
            for (band, to) in line[first_band..first_band + COLUMNS].iter_mut().enumerate() {
                *to = bands[band * LINES + WHOLE + rest];
            }
        }
    }
    lines
}

/// Samples in the order band, time. Every other band runs backwards in frequency.
#[inline(always)]
fn by_band<V: Vectors>(vectors: V, samples: &[[f32; BANDS]; LINES], out: &mut BandSamples) {
    const WHOLE: usize = LINES / COLUMNS * COLUMNS;
    for first_band in (0..BANDS).step_by(V::COUNT) {
        for start in (0..WHOLE).step_by(COLUMNS) {
            let mut columns = [vectors.splat(0.0); COLUMNS];
            for (column, sample) in columns.iter_mut().zip(&samples[start..]) {
                *column = vectors.load_at(sample, first_band);
            }
            let mut rows = [[0.0; COLUMNS]; COLUMNS];
            vectors.store_columns(columns, &mut rows);
            for (band, row) in out[first_band..first_band + V::COUNT].iter_mut().zip(rows) {
                band[start..start + COLUMNS].copy_from_slice(&row);
            }
        }
    }
    for (index, band) in out.iter_mut().enumerate() {
        for (time, sample) in band[..LINES].iter_mut().enumerate().skip(WHOLE) {
            *sample = samples[time][index];
        }
    }
    for band in out.iter_mut().skip(1).step_by(2) {
        for sample in band[..LINES].iter_mut().skip(1).step_by(2) {
            *sample = -*sample;
        }
    }
}

type Block<V> = [<V as Vectors>::Vector; LINES];

/// Both halves of a windowed transform of 18 lines.
#[inline(always)]
fn long_block<V: Vectors>(vectors: V, input: &Block<V>, window: Window) -> (Block<V>, Block<V>) {
    let lines = dct_iv_18(vectors, input);
    let weight = |index: usize| vectors.splat(LONG_WINDOWS[window as usize][index]);
    let mut halves = (lines, lines);
    for index in 0..HALF {
        halves.0[index] = lines[HALF + index] * weight(index);
        halves.0[HALF + index] = -lines[LINES - 1 - index] * weight(HALF + index);
        halves.1[index] = -lines[HALF - 1 - index] * weight(LINES + index);
        halves.1[HALF + index] = -lines[index] * weight(LINES + HALF + index);
    }
    halves
}

/// Three transforms of 6 lines, one after the other in the middle of the time of a long one.
#[inline(always)]
fn short_blocks<V: Vectors>(vectors: V, input: &Block<V>) -> (Block<V>, Block<V>) {
    let zero = vectors.splat(0.0);
    let mut samples = [zero; 2 * LINES];
    for window in 0..WINDOWS {
        let lines: [V::Vector; SHORT_LINES] = core::array::from_fn(|index| {
            let row = &SHORT_COSINES[index];
            let term = |line: usize| input[WINDOWS * line + window] * vectors.splat(row[line]);
            (term(0) + term(1)) + (term(2) + term(3)) + (term(4) + term(5))
        });
        let out = &mut samples[SHORT_LINES * (window + 1)..][..SHORT_SAMPLES];
        for (index, out) in out.iter_mut().enumerate() {
            let value = match index {
                0..3 => lines[index + 3],
                3..9 => -lines[8 - index],
                _ => -lines[index - 9],
            };
            *out = *out + value * vectors.splat(SHORT_WINDOW[index]);
        }
    }
    let [first, second] = samples.as_chunks().0 else {
        return ([zero; LINES], [zero; LINES]);
    };
    (*first, *second)
}

/// Cosine transform of type IV, `X[n]` is the sum of `x[k] * cos(pi / 72 * (2 * n + 1) * (2 * k + 1))`.
#[inline(always)]
fn dct_iv_18<V: Vectors>(vectors: V, input: &Block<V>) -> Block<V> {
    let weighted = core::array::from_fn(|line| input[line] * vectors.splat(PRE_TWIDDLES[line]));
    let mut output = dct_18(vectors, &weighted);
    output[0] = output[0] * vectors.splat(0.5);
    for index in 1..LINES {
        output[index] = output[index] - output[index - 1];
    }
    output
}

/// Cosine transform of type II, made of two of half the length.
#[inline(always)]
fn dct_18<V: Vectors>(vectors: V, input: &Block<V>) -> Block<V> {
    let mut sums = [input[0]; HALF];
    let mut differences = sums;
    for index in 0..HALF {
        let (first, last) = (input[index], input[LINES - 1 - index]);
        sums[index] = first + last;
        differences[index] = (first - last) * vectors.splat(HALF_SECANTS[index]);
    }
    let (even, odd) = (dct_9(vectors, &sums), dct_9(vectors, &differences));
    let mut output = *input;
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
fn dct_9<V: Vectors>(vectors: V, x: &[V::Vector; HALF]) -> [V::Vector; HALF] {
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

    let (c1, c2, c3, c4) = (
        vectors.splat(C1),
        vectors.splat(C2),
        vectors.splat(C3),
        vectors.splat(C4),
    );
    let (c5, c7, c8) = (vectors.splat(C5), vectors.splat(C7), vectors.splat(C8));
    let middle = x[4];
    let [a0, a1, a2, a3]: [V::Vector; 4] = core::array::from_fn(|k| x[k] + x[8 - k]);
    let [b0, b1, b2, b3]: [V::Vector; 4] = core::array::from_fn(|k| x[k] - x[8 - k]);
    let outer = a0 + a2 + a3;
    let inner = a1 + middle;
    let half = a1 * vectors.splat(0.5);
    let b1 = b1 * c3;
    [
        outer + inner,
        b0 * c1 + b1 + b2 * c5 + b3 * c7,
        a0 * c2 + half - a2 * c8 - a3 * c4 - middle,
        (b0 - b2 - b3) * c3,
        a0 * c4 - half - a2 * c2 + a3 * c8 + middle,
        b0 * c5 - b1 - b2 * c7 + b3 * c1,
        outer * vectors.splat(0.5) - inner,
        b0 * c7 - b1 + b2 * c1 - b3 * c5,
        a0 * c8 - half + a2 * c4 - a3 * c2 + middle,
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
        let mut out = crate::codecs::synthesis::SILENT_BANDS;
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
