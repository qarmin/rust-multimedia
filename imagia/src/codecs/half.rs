//! Half floats (IEEE 754, 16 bits) as `f32`.

pub(super) fn half_to_f32(h: u16) -> f32 {
    let sign = u32::from(h & 0x8000) << 16;
    let (exp, frac) = (u32::from((h >> 10) & 31), u32::from(h & 0x3FF));
    match exp {
        0 => f32::from_bits(sign | (frac as f32 * f32::from_bits(0x3380_0000)).to_bits()),
        31 if frac == 0 => f32::from_bits(sign | 0x7F80_0000),
        31 => f32::NAN,
        _ => f32::from_bits(sign | ((exp + 112) << 23) | (frac << 13)),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn half_to_f32_matches_the_arithmetic_definition() {
        for h in 0..=u16::MAX {
            let sign = if h & 0x8000 != 0 { -1.0f32 } else { 1.0 };
            let (exp, frac) = ((h >> 10) & 31, f32::from(h & 0x3FF));
            let expected = match exp {
                0 => sign * frac * (-24f32).exp2(),
                31 if frac == 0.0 => sign * f32::INFINITY,
                31 => f32::NAN,
                _ => sign * (1.0 + frac / 1024.0) * f32::from(exp as i8 - 15).exp2(),
            };
            let got = super::half_to_f32(h);
            assert!(
                got.to_bits() == expected.to_bits() || (got.is_nan() && expected.is_nan()),
                "{h:#06x}: {got} vs {expected}"
            );
        }
    }
}
