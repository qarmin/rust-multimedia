//! ITU-T G.726: codes of 2 to 5 bits for one channel, one behind the other from the highest or the lowest bit of a byte on. Predictor and size of the steps follow from the codes before, so the sound comes closer to the right one after a jump, but there is no place where it is exact at once.

use crate::{
    bits::BitReader,
    low_bits::LowBitReader,
    media::{AdpcmKind, Endian},
};

/// What a code means besides its sign: the logarithm of the difference (`DQLN`), how the size of the steps moves (`WI`) and how lively the signal is (`FI`).
struct Level {
    log: i32,
    scale: i32,
    activity: i32,
}

const fn level(log: i32, scale: i32, activity: i32) -> Level {
    Level { log, scale, activity }
}

/// The logarithm of nothing.
const NONE: i32 = -2048;
const LEVELS_2: [Level; 2] = [level(116, -22, 0), level(365, 439, 7)];
const LEVELS_3: [Level; 4] = [
    level(NONE, -4, 0),
    level(135, 30, 1),
    level(273, 137, 2),
    level(373, 582, 7),
];
const LEVELS_4: [Level; 8] = [
    level(NONE, -12, 0),
    level(4, 18, 0),
    level(135, 41, 0),
    level(213, 64, 1),
    level(273, 112, 1),
    level(323, 198, 1),
    level(373, 355, 3),
    level(425, 1122, 7),
];
const LEVELS_5: [Level; 16] = [
    level(NONE, 14, 0),
    level(-66, 14, 0),
    level(28, 24, 0),
    level(104, 39, 0),
    level(169, 40, 0),
    level(224, 41, 1),
    level(274, 58, 1),
    level(318, 100, 1),
    level(358, 141, 1),
    level(395, 179, 1),
    level(429, 219, 2),
    level(459, 280, 3),
    level(488, 358, 4),
    level(514, 440, 5),
    level(539, 529, 6),
    level(566, 696, 6),
];

const FASTEST: i32 = 5120;
const SLOWEST: i32 = 544;

/// A number with six bits of precision, as the predictor multiplies them.
#[derive(Debug, Clone, Copy)]
struct Short {
    is_negative: bool,
    exponent: u32,
    mantissa: i32,
}

impl Short {
    const ZERO: Self = Self::new(false, 0);

    const fn new(is_negative: bool, magnitude: i32) -> Self {
        let exponent = u32::BITS - magnitude.cast_unsigned().leading_zeros();
        Self {
            is_negative,
            exponent,
            mantissa: if magnitude == 0 {
                32
            } else {
                (magnitude << 6) >> exponent
            },
        }
    }

    /// Sub-block `FMULT`.
    const fn times(self, factor: i32) -> i32 {
        const ONE: u32 = 26;
        const MAX: i32 = 0x7fff;
        let magnitude = if factor < 0 {
            -(factor >> 2) & 0x1fff
        } else {
            factor >> 2
        };
        let factor = Self::new(factor < 0, magnitude);
        let exponent = self.exponent + factor.exponent;
        let mantissa = ((self.mantissa * factor.mantissa + 48) >> 4) << 7;
        let product = if exponent <= ONE {
            mantissa >> (ONE - exponent)
        } else {
            (mantissa << (exponent - ONE)) & MAX
        };
        if self.is_negative == factor.is_negative {
            product
        } else {
            -product
        }
    }
}

#[derive(Debug)]
pub(super) struct State {
    fast_scale: i32,
    slow_scale: i32,
    /// Averages of the activity over a short and a long time.
    short_activity: i32,
    long_activity: i32,
    /// How much the fast scale counts.
    speed: i32,
    is_tone: bool,
    poles: [i32; 2],
    zeros: [i32; 6],
    last_samples: [Short; 2],
    last_differences: [Short; 6],
    last_signs: [bool; 2],
}

impl Default for State {
    fn default() -> Self {
        Self {
            fast_scale: SLOWEST,
            slow_scale: 34816,
            short_activity: 0,
            long_activity: 0,
            speed: 0,
            is_tone: false,
            poles: [0; 2],
            zeros: [0; 6],
            last_samples: [Short::ZERO; 2],
            last_differences: [Short::ZERO; 6],
            last_signs: [false; 2],
        }
    }
}

/// Keeps 16 bits, as all sums of the recommendation do.
const fn wrap(value: i32) -> i32 {
    value as i16 as i32
}

impl State {
    fn next(&mut self, is_negative: bool, level: &Level, has_slow_leak: bool) -> i32 {
        let from_zeros = self.last_differences.iter().zip(self.zeros);
        let from_zeros = wrap(from_zeros.map(|(difference, factor)| difference.times(factor)).sum());
        let from_poles: i32 = (self.last_samples.iter().zip(self.poles))
            .map(|(sample, factor)| sample.times(factor))
            .sum();
        let prediction = wrap(from_zeros + from_poles) >> 1;

        let slow = self.slow_scale >> 6;
        let difference = self.fast_scale - slow;
        let moved = (difference.abs() * (self.speed >> 2).min(64)) >> 6;
        let scale = slow + if difference < 0 { -moved } else { moved };

        let log = level.log + (scale >> 2);
        let magnitude = if log < 0 {
            0
        } else {
            ((128 + (log & 127)) << 7) >> (14 - (log >> 7)).max(0)
        };
        let difference = if is_negative { -magnitude } else { magnitude };
        let sample = wrap(prediction + difference);

        let has_jumped = self.is_tone && magnitude > self.jump();
        self.adapt_predictor(difference + (from_zeros >> 1), is_negative, magnitude, has_slow_leak);
        self.adapt_scale(scale, level, has_jumped);
        self.last_differences.rotate_right(1);
        self.last_differences[0] = Short::new(is_negative, magnitude);
        self.last_samples = [Short::new(sample < 0, sample.abs() & 0x7fff), self.last_samples[0]];
        sample
    }

    /// A difference above it ends a tone of a modem.
    const fn jump(&self) -> i32 {
        let (whole, part) = (self.slow_scale >> 15, (self.slow_scale >> 10) & 31);
        let limit = if whole > 9 { 31 << 10 } else { (32 + part) << whole };
        (limit + (limit >> 1)) >> 1
    }

    fn adapt_predictor(&mut self, partial: i32, is_negative: bool, magnitude: i32, has_slow_leak: bool) {
        const MAX_SECOND: i32 = 12288;
        const MAX_SUM: i32 = 15360;
        const MAX_FIRST_EFFECT: i32 = 8191;
        let partial = wrap(partial);
        let sign = partial < 0;
        let [last, before_last] = self.last_signs;
        let [first, second] = self.poles;
        let signed = |value: i32, is_same: bool| if is_same { value } else { -value };
        let (gain, second_gain) = if partial == 0 {
            (0, 0)
        } else {
            let effect = first.clamp(-MAX_FIRST_EFFECT, MAX_FIRST_EFFECT) << 2;
            let second = signed(1 << 14, sign == before_last) - signed(effect, sign == last);
            (signed(192, sign == last), second >> 7)
        };
        let second = (second + second_gain - (second >> 7)).clamp(-MAX_SECOND, MAX_SECOND);
        let limit = MAX_SUM - second;
        self.poles = [(first + gain - (first >> 8)).clamp(-limit, limit), second];
        let leak = if has_slow_leak { 9 } else { 8 };
        for (factor, last) in self.zeros.iter_mut().zip(&self.last_differences) {
            let gain = if magnitude == 0 { 0 } else { 128 };
            *factor += signed(gain, is_negative == last.is_negative) - (*factor >> leak);
        }
        self.last_signs = [sign, last];
    }

    fn adapt_scale(&mut self, scale: i32, level: &Level, has_jumped: bool) {
        const TONE: i32 = -11776;
        const QUIET: i32 = 1536;
        self.fast_scale = (scale + (((level.scale << 5) - scale) >> 5)).clamp(SLOWEST, FASTEST);
        self.slow_scale += self.fast_scale + (-self.slow_scale >> 6);
        self.short_activity += ((level.activity << 9) - self.short_activity) >> 5;
        self.long_activity += ((level.activity << 11) - self.long_activity) >> 7;
        if has_jumped {
            self.poles = [0; 2];
            self.zeros = [0; 6];
            self.is_tone = false;
            self.speed = 256;
            return;
        }
        self.is_tone = self.poles[1] < TONE;
        let change = ((self.short_activity << 2) - self.long_activity).abs();
        let is_steady = scale >= QUIET && change < self.long_activity >> 3 && !self.is_tone;
        self.speed += (if is_steady { 0 } else { 1 << 9 } - self.speed) >> 4;
    }
}

/// How the codes lie in the bytes.
#[derive(Debug, Clone, Copy)]
pub(super) struct Codes {
    pub(super) bits: u8,
    pub(super) endian: Endian,
}

/// The samples have 14 bits, which become the upper ones of 16.
pub(super) fn decode(data: &[u8], codes: Codes, state: &mut State, out: &mut [i32]) {
    let bits = u32::from(codes.bits);
    match codes.endian {
        Endian::Big => {
            let mut reader = BitReader::new(data);
            decode_codes(|| reader.bits(bits) as u32, bits, state, out);
        }
        Endian::Little => {
            let mut reader = LowBitReader::new(data);
            decode_codes(|| reader.bits(bits), bits, state, out);
        }
    }
}

fn decode_codes(mut next: impl FnMut() -> u32, bits: u32, state: &mut State, out: &mut [i32]) {
    let levels: &[Level] = match bits {
        2 => &LEVELS_2,
        3 => &LEVELS_3,
        4 => &LEVELS_4,
        _ => &LEVELS_5,
    };
    for out in out {
        let code = next() as usize;
        let is_negative = code >> (bits - 1) != 0;
        let magnitude = if is_negative { !code } else { code } & (levels.len() - 1);
        if let Some(level) = levels.get(magnitude) {
            let sample = state.next(is_negative, level, bits == u32::from(AdpcmKind::MAX_G726_BITS));
            *out = (sample << 2).clamp(i32::from(i16::MIN), i32::from(i16::MAX));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_orders_of_bits_tell_the_same() {
        let decoded = |data: &[u8], endian| {
            let mut out = [0; 8];
            decode(data, Codes { bits: 3, endian }, &mut State::default(), &mut out);
            out
        };
        // The codes 1, 2, 3, 4, 5, 6, 7, 0.
        let from_highest = decoded(&[0b0010_1001, 0b1100_1011, 0b1011_1000], Endian::Big);
        let from_lowest = decoded(&[0b1101_0001, 0b0101_1000, 0b0001_1111], Endian::Little);
        assert_eq!(from_highest, from_lowest);
        assert!(from_highest.iter().any(|&sample| sample != 0));
    }
}
