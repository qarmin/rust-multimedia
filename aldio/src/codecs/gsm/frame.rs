//! From the numbers of a frame to its samples, in the arithmetic of 16 bits that clause 5 of the standard tells for every step, so that all decoders agree in every bit.

#![expect(clippy::indexing_slicing, reason = "all indexes are those of arrays of fixed size")]

/// In a frame.
pub(super) const SAMPLES: usize = 160;
/// Of one of its four parts.
const PART_SAMPLES: usize = 40;
/// Most samples between a sound and its repetition.
pub(super) const HISTORY: usize = 120;
const LAGS: core::ops::RangeInclusive<i32> = PART_SAMPLES as i32..=HISTORY as i32;
/// Of the filter that takes back what made the high tones louder.
const EMPHASIS: i32 = 28180;
/// Samples between two pulses.
const GRID: usize = 3;
/// The standard gives samples of 13 bits.
const UNUSED_BITS: u32 = 3;

/// Of a code of a coefficient: what it is moved by (`MIC`), the middle (`B`), and the inverse of the step (`INVA`).
const COEFFICIENTS: [(i32, i32, i32); 8] = [
    (-32, 0, 13107),
    (-32, 0, 13107),
    (-16, 2048, 13107),
    (-16, -2560, 13107),
    (-8, 94, 19223),
    (-8, -1792, 17476),
    (-4, -341, 31454),
    (-4, -1144, 29708),
];
/// How loud the repeated sound is (`QLB`).
const GAINS: [i32; 4] = [3277, 11469, 21299, 32767];
/// The part of a level behind its power of two (`FAC`).
const MANTISSAS: [i32; 8] = [18431, 20479, 22527, 24575, 26623, 28671, 30719, 32767];

#[derive(Debug, Default)]
pub(super) struct Frame {
    pub(super) coefficients: [i32; 8],
    pub(super) parts: [Part; 4],
}

#[derive(Debug, Default)]
pub(super) struct Part {
    pub(super) lag: i32,
    pub(super) gain: i32,
    pub(super) grid: i32,
    pub(super) level: i32,
    pub(super) pulses: [i32; 13],
}

/// What a frame leaves for the next one.
#[derive(Debug)]
pub(super) struct State {
    coefficients: [i32; 8],
    /// The sound in front of the filter; behind the history there is room for a frame.
    residual: [i32; HISTORY + SAMPLES],
    lag: usize,
    lattice: [i32; 9],
    last: i32,
}

impl Default for State {
    fn default() -> Self {
        Self {
            coefficients: [0; 8],
            residual: [0; HISTORY + SAMPLES],
            lag: PART_SAMPLES,
            lattice: [0; 9],
            last: 0,
        }
    }
}

fn saturate(value: i32) -> i32 {
    value.clamp(i32::from(i16::MIN), i32::from(i16::MAX))
}

fn add(left: i32, right: i32) -> i32 {
    saturate(left + right)
}

/// With rounding.
fn multiply(left: i32, right: i32) -> i32 {
    saturate((left * right + (1 << 14)) >> 15)
}

fn entry(table: &[i32], index: i32) -> i32 {
    table.get(index as usize).copied().unwrap_or_default()
}

impl Part {
    /// Power of two and mantissa of the level.
    const fn split_level(&self) -> (i32, i32) {
        let mut exponent = if self.level > 15 { (self.level >> 3) - 1 } else { 0 };
        let mut mantissa = self.level - (exponent << 3);
        if mantissa == 0 {
            return (-4, 7);
        }
        while mantissa <= 7 {
            mantissa = mantissa << 1 | 1;
            exponent -= 1;
        }
        (exponent, mantissa - 8)
    }

    fn pulses(&self) -> [i32; PART_SAMPLES] {
        let (exponent, mantissa) = self.split_level();
        let shift = 6 - exponent;
        let half = 1 << shift >> 1;
        let factor = entry(&MANTISSAS, mantissa);
        let mut pulses = [0; PART_SAMPLES];
        let places = pulses.iter_mut().skip(self.grid as usize).step_by(GRID);
        for (pulse, code) in places.zip(self.pulses) {
            *pulse = add(multiply(factor, (code * 2 - 7) << 12), half) >> shift;
        }
        pulses
    }
}

/// The logarithms of the coefficients.
fn read_coefficients(codes: [i32; 8]) -> [i32; 8] {
    let mut values = codes;
    for (value, (least, middle, inverse)) in values.iter_mut().zip(COEFFICIENTS) {
        let scaled = multiply(inverse, saturate(((*value + least) << 10) - middle * 2));
        *value = add(scaled, scaled);
    }
    values
}

/// From the logarithm to the factor of the filter, in three straight lines.
fn factor_of(value: i32) -> i32 {
    let size = value.abs().min(i32::from(i16::MAX));
    let factor = match size {
        ..11059 => size << 1,
        11059..20070 => size + 11059,
        _ => add(size >> 2, 26112),
    };
    if value < 0 { -factor } else { factor }
}

impl State {
    pub(super) fn decode(&mut self, frame: &Frame, out: &mut [i32; SAMPLES]) {
        for (index, part) in frame.parts.iter().enumerate() {
            self.repeat(part, HISTORY + index * PART_SAMPLES);
        }
        out.copy_from_slice(&self.residual[HISTORY..]);
        self.residual.copy_within(SAMPLES.., 0);

        let new = read_coefficients(frame.coefficients);
        let old = core::mem::replace(&mut self.coefficients, new);
        // The filter glides from the old coefficients to the new ones.
        let first = |old: i32, new: i32| add(add(old >> 2, new >> 2), old >> 1);
        let second = |old: i32, new: i32| add(old >> 1, new >> 1);
        let third = |old: i32, new: i32| add(add(old >> 2, new >> 2), new >> 1);
        let mix = |by: fn(i32, i32) -> i32| core::array::from_fn(|index| factor_of(by(old[index], new[index])));
        let (start, rest) = out.split_at_mut(13);
        let (middle, rest) = rest.split_at_mut(14);
        let (end, rest) = rest.split_at_mut(13);
        self.filter(&mix(first), start);
        self.filter(&mix(second), middle);
        self.filter(&mix(third), end);
        self.filter(&new.map(factor_of), rest);
    }

    /// Adds earlier sound to the pulses of a part, which begins at `start`.
    fn repeat(&mut self, part: &Part, start: usize) {
        // The last distance goes on when the new one is impossible.
        if LAGS.contains(&part.lag) {
            self.lag = part.lag as usize;
        }
        let gain = entry(&GAINS, part.gain);
        for (index, pulse) in part.pulses().into_iter().enumerate() {
            let place = start + index;
            self.residual[place] = add(pulse, multiply(gain, self.residual[place - self.lag]));
        }
    }

    fn filter(&mut self, factors: &[i32; 8], samples: &mut [i32]) {
        for sample in samples {
            let mut value = *sample;
            for (index, &factor) in factors.iter().enumerate().rev() {
                let before = self.lattice[index];
                value = saturate(value - multiply(factor, before));
                self.lattice[index + 1] = add(before, multiply(factor, value));
            }
            self.lattice[0] = value;
            self.last = add(value, multiply(self.last, EMPHASIS));
            *sample = add(self.last, self.last) >> UNUSED_BITS << UNUSED_BITS;
        }
    }
}
