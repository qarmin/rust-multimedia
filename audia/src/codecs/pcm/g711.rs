//! Expansion of ITU-T G.711 to 16 bits.

const SIGN: u8 = 0x80;
const MANTISSA: u8 = 0x0f;
const SEGMENT_SHIFT: u8 = 4;
const SEGMENT: u8 = 0x07;

/// Every second bit of A-law is sent inverted.
const ALAW_TOGGLE: u8 = 0x55;
/// Added to the magnitude before mu-law splits it into segments.
const MULAW_BIAS: i32 = 0x84;

pub(super) fn from_alaw(code: u8) -> i32 {
    let code = code ^ ALAW_TOGGLE;
    let segment = (code >> SEGMENT_SHIFT) & SEGMENT;
    let step = (i32::from(code & MANTISSA) << 4) + 8;
    let magnitude = match segment {
        0 => step,
        _ => (step + 0x100) << (segment - 1),
    };
    if code & SIGN == 0 { -magnitude } else { magnitude }
}

pub(super) fn from_mulaw(code: u8) -> i32 {
    let code = !code;
    let segment = (code >> SEGMENT_SHIFT) & SEGMENT;
    let step = (i32::from(code & MANTISSA) << 3) + MULAW_BIAS;
    let magnitude = (step << segment) - MULAW_BIAS;
    if code & SIGN == 0 { magnitude } else { -magnitude }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extremes_and_zero() {
        assert_eq!([0xd5, 0x55, 0xaa, 0x2a].map(from_alaw), [8, -8, 32256, -32256]);
        assert_eq!([0xff, 0x7f, 0x80, 0x00].map(from_mulaw), [0, 0, 32124, -32124]);
    }
}
