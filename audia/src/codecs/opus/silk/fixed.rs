//! Products and quotients of numbers with bits behind the point, rounded as libopus 1.5.2 does (`silk/macros.h`, `SigProc_FIX.h` and `Inlines.h`): a pure tone makes the smallest difference grow until the sound is another one.

/// The whole part of `a * b / 65536`.
#[inline]
pub(in crate::codecs::opus) const fn times(a: i32, b: i32) -> i32 {
    ((a as i64 * b as i64) >> 16) as i32
}

/// The nearest whole number to `value / (1 << bits)`.
#[inline]
pub(in crate::codecs::opus) const fn rounded(value: i32, bits: u32) -> i32 {
    ((value >> (bits - 1)) + 1) >> 1
}

#[inline]
pub(in crate::codecs::opus) fn to_sample(value: i32) -> i16 {
    value.clamp(i16::MIN.into(), i16::MAX.into()) as i16
}

/// A positive number with its highest bit moved to the second highest place, and by how many bits.
const fn normalized(value: i32) -> (i32, i32) {
    let room = value.leading_zeros() as i32 - 1;
    (value << room, room)
}

/// `1 / value` with 29 bits behind the point, of which 14 are right, for the upper half of a normalized number.
const fn rough_inverse(normalized: i32) -> i32 {
    (i32::MAX >> 2) / (normalized >> 16)
}

const fn moved(value: i32, right: i32) -> i32 {
    if right <= 0 {
        let wide = (value as i64) << -right;
        if wide > i32::MAX as i64 { i32::MAX } else { wide as i32 }
    } else if right < 32 {
        value >> right
    } else {
        0
    }
}

/// `(1 << 47) / value` for a positive value.
pub(in crate::codecs::opus) const fn inverse(value: i32) -> i32 {
    const BITS: i32 = 47;
    let (value, room) = normalized(value);
    let rough = rough_inverse(value);
    let error = ((1 << 29) - times(value, rough)).wrapping_shl(3);
    moved((rough << 16).wrapping_add(times(error, rough)), 61 - room - BITS)
}

/// `(a << 16) / b` for positive values.
pub(in crate::codecs::opus) const fn quotient(a: i32, b: i32) -> i32 {
    const BITS: i32 = 16;
    let ((a, a_room), (b, b_room)) = (normalized(a), normalized(b));
    let rough = rough_inverse(b);
    let first = times(a, rough);
    let product = ((b as i64 * first as i64) >> 32) as i32;
    let rest = a.wrapping_sub(product.wrapping_shl(3));
    moved(first.wrapping_add(times(rest, rough)), 29 + a_room - b_room - BITS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotients_are_nearly_exact() {
        for value in [81_920, 123_457, 65_536_000, 1_686_110_208] {
            let expected = (1_u64 << 47) as f64 / f64::from(value);
            assert!((f64::from(inverse(value)) / expected - 1.0).abs() < 1e-4, "{value}");
            for other in [81_920, 3_000_000, 1_686_110_208] {
                let expected = f64::from(other) / f64::from(value) * 65536.0;
                let found = f64::from(quotient(other, value));
                assert!(
                    (found - expected).abs() < 1.0 + expected * 1e-4,
                    "{other} / {value}: {found} {expected}"
                );
            }
        }
    }
}
