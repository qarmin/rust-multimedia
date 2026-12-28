//! Quantisation of the first method of the standard, the one of H.263, and its inverse.

const LARGEST_LEVEL: i32 = 2047;

pub const MAX_QUANTIZER: i32 = 31;

/// The offset that the decoder adds to the size of a level.
const fn offset(quantizer: i32) -> i32 {
    (quantizer - 1) | 1
}

/// The value that the decoder makes of a level.
pub const fn dequantize(level: i32, quantizer: i32) -> i32 {
    if level == 0 {
        return 0;
    }
    let value = 2 * quantizer * level + level.signum() * offset(quantizer);
    if value > LARGEST_LEVEL {
        LARGEST_LEVEL
    } else if value < -LARGEST_LEVEL - 1 {
        -LARGEST_LEVEL - 1
    } else {
        value
    }
}

/// The level that the decoder rebuilds nearest to a coefficient, none for small ones.
pub fn quantize(coefficient: i32, quantizer: i32) -> i32 {
    let size = coefficient.abs() - offset(quantizer);
    if size <= 0 {
        return 0;
    }
    let level = (size + quantizer) / (2 * quantizer);
    level.min(LARGEST_LEVEL / (2 * quantizer).max(1)) * coefficient.signum()
}

/// The quantiser of the standard that has about the step of the quantiser of H.264 at `qp`.
pub fn quantizer_of_qp(qp: f64) -> i32 {
    let step = 0.625 * (qp / 6.0).exp2();
    ((step / 2.0).round() as i32).clamp(1, MAX_QUANTIZER)
}

/// The scale factor of the DC coefficient of intra blocks.
pub const fn dc_scaler(quantizer: i32, luma: bool) -> i32 {
    match (quantizer, luma) {
        (..5, _) => 8,
        (5..9, true) => 2 * quantizer,
        (9..25, true) => quantizer + 8,
        (_, true) => 2 * quantizer - 16,
        (5..25, false) => i32::midpoint(quantizer, 13),
        (_, false) => quantizer - 6,
    }
}

/// Division to the nearest number, halves away from zero.
pub const fn rounded(value: i32, divisor: i32) -> i32 {
    let half = divisor / 2;
    if value < 0 {
        (value - half) / divisor
    } else {
        (value + half) / divisor
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dequantisation_of_a_quantised_value_is_close() {
        for quantizer in [1, 4, 5, 13, 31] {
            for coefficient in [-1500, -200, -17, 0, 9, 64, 300, 1900] {
                let level = quantize(coefficient, quantizer);
                let error = (dequantize(level, quantizer) - coefficient).abs();
                assert!(
                    error <= 2 * quantizer + offset(quantizer),
                    "q {quantizer} c {coefficient} error {error}"
                );
            }
        }
    }
}
