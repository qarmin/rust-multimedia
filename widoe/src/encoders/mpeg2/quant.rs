//! Quantisation with the flat weights of 16 that the stream header asks for, and the dequantisation of the decoder.

/// The largest and the smallest value of a dequantised coefficient.
const LARGEST: i32 = 2047;
const SMALLEST: i32 = -2048;
/// Quantiser scale codes up to which the DC coefficients of intra blocks have 10 and 9 bits.
const CODE_FOR_TEN_BITS: i32 = 1;
const CODE_FOR_NINE_BITS: i32 = 3;

/// How finely the DC coefficients of intra blocks are coded: bits beyond eight.
#[derive(Clone, Copy)]
pub struct DcPrecision(pub u32);

impl DcPrecision {
    pub const fn for_code(code: i32) -> Self {
        Self(if code <= CODE_FOR_TEN_BITS {
            2
        } else if code <= CODE_FOR_NINE_BITS {
            1
        } else {
            0
        })
    }

    pub const fn step(self) -> i32 {
        8 >> self.0
    }

    /// The level that is expected at the start of a slice.
    pub const fn middle(self) -> i32 {
        128 << self.0
    }

    pub const fn largest(self) -> i32 {
        (256 << self.0) - 1
    }
}

const INTRA_ROUNDING: f64 = 0.45;
/// Codes from here on stand for steps that grow faster than the code when the picture asks for scales that are not linear (table 7-6).
const FIRST_COARSE_CODE: i32 = 25;
const COARSE_STEPS: i32 = 31 - FIRST_COARSE_CODE;
/// Half of the scale of the first of them, which is one step beyond the coarsest linear one, and what each adds.
const FIRST_COARSE: i32 = 32;
const COARSE_DISTANCE: i32 = 4;
const MISMATCH_PLACE: usize = 63;

/// Half of the quantiser scale for a quality parameter on the scale of the H.264 quantiser, called the code everywhere here, as it is that with
/// linear scales.
pub fn code_of_qp(qp: f64) -> i32 {
    let half = 0.625 * (qp / 6.0).exp2() / 2.0;
    let code = half.round() as i32;
    if code < FIRST_COARSE {
        return code.max(1);
    }
    let steps = (half - f64::from(FIRST_COARSE)) / f64::from(COARSE_DISTANCE);
    FIRST_COARSE + COARSE_DISTANCE * (steps.round() as i32).clamp(0, COARSE_STEPS)
}

/// Whether the picture has to ask for scales that are not linear.
pub const fn is_coarse(code: i32) -> bool {
    code >= FIRST_COARSE
}

/// What a slice says for a code.
pub const fn written_code(code: i32) -> u32 {
    if is_coarse(code) {
        (FIRST_COARSE_CODE + (code - FIRST_COARSE) / COARSE_DISTANCE) as u32
    } else {
        code as u32
    }
}

pub fn quantize_intra(coefficient: i32, code: i32) -> i32 {
    let step = f64::from(2 * code);
    let level = (f64::from(coefficient.abs()) / step + INTRA_ROUNDING).floor() as i32;
    level.min(LARGEST) * coefficient.signum()
}

/// A decoder rebuilds a level `L` as `(2 L + 1) code`, the middle of the interval, so plain division is the best rounding.
pub fn quantize_inter(coefficient: i32, code: i32) -> i32 {
    (coefficient.abs() / (2 * code)).min(LARGEST) * coefficient.signum()
}

pub fn dequantize_intra(level: i32, code: i32) -> i32 {
    (2 * level * code).clamp(SMALLEST, LARGEST)
}

pub fn dequantize_inter(level: i32, code: i32) -> i32 {
    ((2 * level + level.signum()) * code).clamp(SMALLEST, LARGEST)
}

/// The last coefficient is made odd when the sum of all of them is even, in every block that has been decoded.
pub fn mismatch_control(block: &mut [i32; 64]) {
    if block.iter().sum::<i32>() % 2 == 0 {
        block[MISMATCH_PLACE] ^= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_coarsest_quantisers_are_not_linear() {
        for (qp, code, written) in [
            (0.0, 1, 1),
            (39.9, 31, 31),
            (40.0, 32, 25),
            (42.0, 40, 27),
            (51.0, 56, 31),
        ] {
            assert_eq!(code_of_qp(qp), code, "{qp}");
            assert_eq!(written_code(code), written, "{qp}");
            assert_eq!(is_coarse(code), qp >= 40.0);
        }
    }
}
