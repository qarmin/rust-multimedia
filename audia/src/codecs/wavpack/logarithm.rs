//! Numbers as their logarithm to the base 2 with 8 bits behind the point. One is added to it, so that 0 stands for zero.
#![expect(
    clippy::indexing_slicing,
    clippy::while_float,
    reason = "tables that the compiler computes, where iterators are not possible"
)]

/// The 256th root of 2.
const STEP: f64 = 1.002_711_275_050_202_5;
/// The 512th root of 2.
const HALF_STEP: f64 = 1.001_354_719_892_108_2;
const FRACTION_BITS: u32 = 8;
/// Bits of a number between 256 and 511, whose lowest 8 stand in the tables.
const MANTISSA_BITS: u32 = FRACTION_BITS + 1;

/// 256 * (2^(i/256) - 1), rounded
const POWERS: [u8; 256] = {
    let mut table = [0; 256];
    let (mut index, mut power) = (0, 1.0);
    while index < table.len() {
        table[index] = ((power - 1.0) * 256.0 + 0.5) as u8;
        power *= STEP;
        index += 1;
    }
    table
};

/// 256 * log2(1 + i/256), rounded
const LOGARITHMS: [u8; 256] = {
    let mut table = [0; 256];
    let (mut index, mut logarithm, mut limit) = (0, 0, HALF_STEP);
    while index < table.len() {
        while limit <= 1.0 + index as f64 / 256.0 {
            limit *= STEP;
            logarithm += 1;
        }
        table[index] = logarithm;
        index += 1;
    }
    table
};

fn look_up(table: &[u8; 256], index: u32) -> u32 {
    table.get((index & 0xff) as usize).copied().unwrap_or_default().into()
}

/// The number that belongs to a logarithm. That of a negative number is negative.
pub(super) fn to_number(logarithm: i32) -> i32 {
    let size = logarithm.unsigned_abs();
    let mantissa = look_up(&POWERS, size) | 1 << FRACTION_BITS;
    let bits = size >> FRACTION_BITS;
    let number = if bits <= MANTISSA_BITS {
        mantissa >> (MANTISSA_BITS - bits)
    } else {
        mantissa.wrapping_shl(bits - MANTISSA_BITS)
    }
    .cast_signed();
    if logarithm < 0 { number.wrapping_neg() } else { number }
}

pub(super) fn of_number(number: u32) -> u32 {
    // Makes up for the bits that are cut off below.
    let number = number.wrapping_add(number >> MANTISSA_BITS);
    let bits = u32::BITS - number.leading_zeros();
    let mantissa = if bits <= MANTISSA_BITS {
        number << (MANTISSA_BITS - bits)
    } else {
        number >> (bits - MANTISSA_BITS)
    };
    (bits << FRACTION_BITS) + look_up(&LOGARITHMS, mantissa)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tables_are_rounded_right() {
        for index in 0..256_u32 {
            let part = f64::from(index) / 256.0;
            assert_eq!(
                f64::from(look_up(&POWERS, index)),
                ((part.exp2() - 1.0) * 256.0).round()
            );
            assert_eq!(
                f64::from(look_up(&LOGARITHMS, index)),
                ((1.0 + part).log2() * 256.0).round()
            );
        }
    }

    #[test]
    fn numbers_come_back_nearly() {
        assert_eq!((to_number(0), of_number(0)), (0, 0));
        assert_eq!((to_number(0x100), to_number(-0x100), of_number(1)), (1, -1, 0x100));
        for number in (1..1 << 30).step_by(999_983) {
            let back = to_number(of_number(number) as i32);
            assert!(
                (f64::from(back) / f64::from(number) - 1.0).abs() < 1.0 / 200.0,
                "{number}"
            );
        }
    }
}
