//! Synthesis filter of MPEG audio and Musepack: 32 bands become sound.

#![expect(clippy::indexing_slicing, reason = "all indexes are those of arrays of fixed size")]

use core::f64::consts::PI;

use crate::{
    lanes::LANES,
    math::cos,
    simd::{self, Vectors},
};

pub(super) const BANDS: usize = 32;
/// Most samples of a band that are filtered at once: a granule of layer III.
pub(super) const MAX_SLOTS: usize = 18;
/// Numbers in the longest vectors.
const MOST_LANES: usize = 8;
const ROOM: usize = MAX_SLOTS.next_multiple_of(MOST_LANES);
const HISTORY: usize = 16;

/// Samples of all bands, one band after the other. Those behind `MAX_SLOTS` are never used.
pub(super) type BandSamples = [[f32; ROOM]; BANDS];

pub(super) const SILENT_BANDS: BandSamples = [[0.0; ROOM]; BANDS];

/// Filter of one channel.
#[derive(Debug, Clone)]
pub(super) struct Synthesis {
    /// The vector V of the specification for the last 16 slots; the newest one is at `newest`.
    history: [[f32; 2 * BANDS]; HISTORY],
    newest: usize,
}

impl Default for Synthesis {
    fn default() -> Self {
        Self {
            history: [[0.0; 2 * BANDS]; HISTORY],
            newest: 0,
        }
    }
}

impl Synthesis {
    /// Turns the first samples of all bands into `out`, whose length is 32 times their number.
    #[expect(
        clippy::use_self,
        reason = "the macro makes a function of its own, which knows no `Self`"
    )]
    pub(super) fn run(&mut self, bands: &BandSamples, out: &mut [f32]) {
        let this = self;
        simd::dispatch!(
            Synthesis::run_with,
            vectors,
            (this: &mut Synthesis, bands: &BandSamples, out: &mut [f32])
        );
    }

    #[inline(always)]
    fn run_with<V: Vectors>(vectors: V, this: &mut Self, bands: &BandSamples, out: &mut [f32]) {
        for (index, out) in out.chunks_mut(BANDS * V::COUNT).enumerate() {
            let mut input = [vectors.splat(0.0); BANDS];
            for (input, band) in input.iter_mut().zip(bands) {
                *input = vectors.load_at(band, index * V::COUNT);
            }
            let spectrum = dct_32(vectors, input);
            let mut slots = [[[0.0; 8]; MOST_LANES]; BANDS / 8];
            for (columns, rows) in spectrum.as_chunks().0.iter().zip(&mut slots) {
                vectors.store_columns(*columns, rows);
            }
            for (lane, out) in out.as_chunks_mut::<BANDS>().0.iter_mut().enumerate() {
                let mut slot = [0.0; BANDS];
                for (to, rows) in slot.as_chunks_mut().0.iter_mut().zip(&slots) {
                    *to = rows[lane];
                }
                this.push(&slot);
                this.window(vectors, out);
            }
        }
    }

    /// Unfolds a cosine transform to the 64 values of V.
    #[inline(always)]
    fn push(&mut self, spectrum: &[f32; BANDS]) {
        const HALF: usize = BANDS / 2;
        self.newest = (self.newest + HISTORY - 1) % HISTORY;
        let (low, high) = spectrum.split_at(HALF);
        let (first, second) = self.history[self.newest].split_at_mut(BANDS);
        let negated = |to: &mut [f32], from: &[f32]| to.iter_mut().zip(from).for_each(|(to, from)| *to = -from);
        let backwards = |to: &mut [f32], from: &[f32]| {
            to.iter_mut().zip(from.iter().rev()).for_each(|(to, from)| *to = -from);
        };
        first[..HALF].copy_from_slice(high);
        first[HALF] = 0.0;
        backwards(&mut first[HALF + 1..], &high[1..]);
        second[0] = -high[0];
        backwards(&mut second[1..HALF], &low[1..]);
        negated(&mut second[HALF..], low);
    }

    #[inline(always)]
    fn window<V: Vectors>(&self, vectors: V, out: &mut [f32; BANDS]) {
        /// All shortest vectors of a slot, which are summed up side by side, because a sum has to wait for the one before.
        const MOST_VECTORS: usize = BANDS / LANES;
        let count = BANDS / V::COUNT;
        let mut sums = [vectors.splat(0.0); MOST_VECTORS];
        for (age, weights) in WINDOW.iter().enumerate() {
            let halves = self.history[(self.newest + age) % HISTORY].as_chunks::<BANDS>().0;
            let values = &halves[age % 2];
            for (index, sum) in sums[..count].iter_mut().enumerate() {
                let place = index * V::COUNT;
                *sum = *sum + vectors.load_at(values, place) * vectors.load_at(weights, place);
            }
        }
        for (index, sum) in sums[..count].iter().enumerate() {
            vectors.store_at(*sum, out, index * V::COUNT);
        }
    }
}

/// `1 / (2 * cos(pi * (2 * k + 1) / (2 * N)))` for the halves of a transform of length `N`.
const fn half_secants<const HALF: usize>() -> [f32; HALF] {
    let mut factors = [0.0; HALF];
    let mut index = 0;
    while index < HALF {
        factors[index] = (0.5 / cos(PI * (2 * index + 1) as f64 / (4 * HALF) as f64)) as f32;
        index += 1;
    }
    factors
}

/// Cosine transform of type II, `X[n]` is the sum of `x[k] * cos(pi / N * n * (k + 1/2))`, made of two of half the length after B. G. Lee.
macro_rules! dct {
    ($name:ident, $half_name:ident, $len:literal) => {
        #[inline(always)]
        fn $name<V: Vectors>(vectors: V, input: [V::Vector; $len]) -> [V::Vector; $len] {
            const HALF: usize = $len / 2;
            const FACTORS: [f32; HALF] = half_secants();
            let mut sums = [input[0]; HALF];
            let mut differences = sums;
            for index in 0..HALF {
                let (first, last) = (input[index], input[$len - 1 - index]);
                sums[index] = first + last;
                differences[index] = (first - last) * vectors.splat(FACTORS[index]);
            }
            let even = $half_name(vectors, sums);
            let odd = $half_name(vectors, differences);
            let mut output = input;
            for index in 0..HALF - 1 {
                output[2 * index] = even[index];
                output[2 * index + 1] = odd[index] + odd[index + 1];
            }
            output[$len - 2] = even[HALF - 1];
            output[$len - 1] = odd[HALF - 1];
            output
        }
    };
}

#[inline(always)]
fn dct_2<V: Vectors>(vectors: V, [first, second]: [V::Vector; 2]) -> [V::Vector; 2] {
    let factor = vectors.splat(core::f32::consts::FRAC_1_SQRT_2);
    [first + second, (first - second) * factor]
}
dct!(dct_4, dct_2, 4);
dct!(dct_8, dct_4, 8);
dct!(dct_16, dct_8, 16);
dct!(dct_32, dct_16, 32);

/// The window D of the specification, cut into the 16 ages of a slot.
static WINDOW: [[f32; BANDS]; HISTORY] = {
    const SCALE: f64 = 65536.0;
    let mut window = [[0.0; BANDS]; HISTORY];
    let mut index = 0;
    while index < BANDS * HISTORY {
        let half = BANDS * HISTORY / 2;
        let value = PROTOTYPE[if index <= half { index } else { 2 * half - index }];
        let sign = if (index / (2 * BANDS)).is_multiple_of(2) {
            1.0
        } else {
            -1.0
        };
        window[index / BANDS][index % BANDS] = (sign * value as f64 / SCALE) as f32;
        index += 1;
    }
    window
};

/// First half of the low pass filter from which all bands are made, times 65536. The second half is its mirror image.
const PROTOTYPE: [i32; 257] = [
    0, -1, -1, -1, -1, -1, -1, -2, -2, -2, -2, -3, -3, -4, -4, -5, -5, -6, -7, -7, -8, -9, -10, -11, -13, -14, -16,
    -17, -19, -21, -24, -26, -29, -31, -35, -38, -41, -45, -49, -53, -58, -63, -68, -73, -79, -85, -91, -97, -104,
    -111, -117, -125, -132, -139, -147, -154, -161, -169, -176, -183, -190, -196, -202, -208, -213, -218, -222, -225,
    -227, -228, -228, -227, -224, -221, -215, -208, -200, -189, -177, -163, -146, -127, -106, -83, -57, -29, 2, 36, 72,
    111, 153, 197, 244, 294, 347, 401, 459, 519, 581, 645, 711, 779, 848, 919, 991, 1064, 1137, 1210, 1283, 1356, 1428,
    1498, 1567, 1634, 1698, 1759, 1817, 1870, 1919, 1962, 2001, 2032, 2057, 2075, 2085, 2087, 2080, 2063, 2037, 2000,
    1952, 1893, 1822, 1739, 1644, 1535, 1414, 1280, 1131, 970, 794, 605, 402, 185, -45, -288, -545, -814, -1095, -1388,
    -1692, -2006, -2330, -2663, -3004, -3351, -3705, -4063, -4425, -4788, -5153, -5517, -5879, -6237, -6589, -6935,
    -7271, -7597, -7910, -8209, -8491, -8755, -8998, -9219, -9416, -9585, -9727, -9838, -9916, -9959, -9966, -9935,
    -9863, -9750, -9592, -9389, -9139, -8840, -8492, -8092, -7640, -7134, -6574, -5959, -5288, -4561, -3776, -2935,
    -2037, -1082, -70, 998, 2122, 3300, 4533, 5818, 7154, 8540, 9975, 11455, 12980, 14548, 16155, 17799, 19478, 21189,
    22929, 24694, 26482, 28289, 30112, 31947, 33791, 35640, 37489, 39336, 41176, 43006, 44821, 46617, 48390, 50137,
    51853, 53534, 55178, 56778, 58333, 59838, 61289, 62684, 64019, 65290, 66494, 67629, 68692, 69679, 70590, 71420,
    72169, 72835, 73415, 73908, 74313, 74630, 74856, 74992, 75038,
];

#[cfg(test)]
mod tests {
    use super::*;

    /// The formulas of the specification, step by step.
    fn by_the_book(slots: &[[f32; BANDS]]) -> Vec<f64> {
        let mut shifted = vec![0.0; 1024];
        let mut out = Vec::new();
        for slot in slots {
            shifted.rotate_right(64);
            for (i, value) in shifted[..64].iter_mut().enumerate() {
                let angle = |k: usize| ((16 + i) * (2 * k + 1)) as f64 * PI / 64.0;
                *value = slot
                    .iter()
                    .enumerate()
                    .map(|(k, &s)| f64::from(s) * angle(k).cos())
                    .sum();
            }
            for j in 0..BANDS {
                let part = |i: usize| {
                    let (first, second) = (shifted[i * 128 + j], shifted[i * 128 + 96 + j]);
                    first * f64::from(WINDOW[2 * i][j]) + second * f64::from(WINDOW[2 * i + 1][j])
                };
                out.push((0..8).map(part).sum());
            }
        }
        out
    }

    #[test]
    fn follows_the_specification() {
        let mut state = 1_u32;
        let slots: Vec<[f32; BANDS]> = (0..36)
            .map(|_| {
                std::array::from_fn(|_| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    state as i32 as f32 / 2_f32.powi(31)
                })
            })
            .collect();
        let expected = by_the_book(&slots);
        let mut filter = Synthesis::default();
        let mut found = Vec::new();
        for part in slots.chunks(MAX_SLOTS) {
            let mut bands = SILENT_BANDS;
            for (time, slot) in part.iter().enumerate() {
                for (band, &sample) in slot.iter().enumerate() {
                    bands[band][time] = sample;
                }
            }
            let mut out = [0.0; MAX_SLOTS * BANDS];
            filter.run(&bands, &mut out);
            found.extend(out);
        }
        for (index, (&found, expected)) in found.iter().zip(expected).enumerate() {
            assert!(
                (f64::from(found) - expected).abs() < 1e-5,
                "sample {index}: {found} {expected}"
            );
        }
    }
}
