use alloc::vec::Vec;

use super::SampleFormat;
#[cfg(not(feature = "std"))]
use crate::float::Float as _;

/// A type that decoded samples can be converted to: `f32`, `i16` and `i32`, at full scale.
///
/// Integers with more bits than the target are rounded; nothing is dithered.
pub trait Sample: Copy + Default + Send + Sync + sealed::Sealed + 'static {
    const FORMAT: SampleFormat;

    /// Converter for integers with `bits` significant bits.
    fn from_int(bits: u8) -> impl Fn(i32) -> Self + Copy;
    fn from_f32(value: f32) -> Self;
    fn from_f64(value: f64) -> Self;
    /// Full scale is -1.0 to 1.0; `i32` loses its lowest bits.
    fn into_f32(self) -> f32;
    fn write_le_bytes(self, out: &mut Vec<u8>);
}

mod sealed {
    pub trait Sealed {}
    impl Sealed for f32 {}
    impl Sealed for i16 {}
    impl Sealed for i32 {}
}

const I16_BITS: u8 = 16;
const I32_BITS: u8 = 32;

impl Sample for f32 {
    const FORMAT: SampleFormat = SampleFormat::F32;

    fn write_le_bytes(self, out: &mut Vec<u8>) {
        out.extend(self.to_le_bytes());
    }

    fn from_int(bits: u8) -> impl Fn(i32) -> Self + Copy {
        let scale = 1.0 / (1_u64 << (bits.clamp(1, I32_BITS) - 1)) as Self;
        move |value| value as Self * scale
    }

    fn from_f32(value: f32) -> Self {
        value
    }

    fn from_f64(value: f64) -> Self {
        value as Self
    }

    fn into_f32(self) -> f32 {
        self
    }
}

impl Sample for i32 {
    const FORMAT: SampleFormat = SampleFormat::Int { bits: I32_BITS };

    fn write_le_bytes(self, out: &mut Vec<u8>) {
        out.extend(self.to_le_bytes());
    }

    fn from_int(bits: u8) -> impl Fn(Self) -> Self + Copy {
        let shift = u32::from(I32_BITS - bits.clamp(1, I32_BITS));
        move |value| value << shift
    }

    fn from_f32(value: f32) -> Self {
        Self::from_f64(f64::from(value))
    }

    fn from_f64(value: f64) -> Self {
        (value * -f64::from(Self::MIN)).round_ties_even() as Self
    }

    fn into_f32(self) -> f32 {
        self as f32 / -(Self::MIN as f32)
    }
}

impl Sample for i16 {
    const FORMAT: SampleFormat = SampleFormat::I16;

    fn write_le_bytes(self, out: &mut Vec<u8>) {
        out.extend(self.to_le_bytes());
    }

    fn from_int(bits: u8) -> impl Fn(i32) -> Self + Copy {
        let bits = bits.clamp(1, I32_BITS);
        let up = u32::from(I16_BITS.saturating_sub(bits));
        let down = u32::from(bits.saturating_sub(I16_BITS));
        let half = (1_i32 << down) >> 1;
        move |value| {
            let rounded = value.saturating_add(half) >> down;
            (rounded << up).min(i32::from(Self::MAX)) as Self
        }
    }

    fn from_f32(value: f32) -> Self {
        (value * -f32::from(Self::MIN)).round_ties_even() as Self
    }

    fn from_f64(value: f64) -> Self {
        (value * -f64::from(Self::MIN)).round_ties_even() as Self
    }

    fn into_f32(self) -> f32 {
        f32::from(self) / -f32::from(Self::MIN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_scale_to_the_full_range() {
        assert_eq!([-128, 0, 127].map(i16::from_int(8)), [-32768, 0, 127 << 8]);
        assert_eq!([-32768, 5, 32767].map(i16::from_int(16)), [-32768, 5, 32767]);
        assert_eq!(
            [-0x0080_0000, 0x7f, 0x80, 0x007f_ffff].map(i16::from_int(24)),
            [-32768, 0, 1, 32767]
        );
        assert_eq!([i32::MIN, i32::MAX].map(i16::from_int(32)), [i16::MIN, i16::MAX]);
        assert_eq!([-32768, 1].map(i32::from_int(16)), [i32::MIN, 1 << 16]);
        assert_eq!([-32768, 16384].map(f32::from_int(16)), [-1.0, 0.5]);
        assert_eq!([i32::MIN, 1 << 30].map(f32::from_int(32)), [-1.0, 0.5]);
    }

    #[test]
    fn floats_beyond_full_scale_are_clipped() {
        assert_eq!(
            [-2.0, -1.0, 0.5, 1.0].map(i16::from_f32),
            [-32768, -32768, 16384, 32767]
        );
        assert_eq!([-1.0, 1.0].map(i32::from_f64), [i32::MIN, i32::MAX]);
        assert_eq!(i16::from_f32(f32::NAN), 0);
        assert_eq!(f32::from_f64(1.5), 1.5);
    }

    #[test]
    fn samples_convert_back() {
        assert_eq!(
            [i16::MIN, -1, 0, 5, i16::MAX].map(|sample| i16::from_f32(sample.into_f32())),
            [i16::MIN, -1, 0, 5, i16::MAX]
        );
        assert_eq!([i32::MIN, 1 << 30].map(Sample::into_f32), [-1.0, 0.5]);
    }
}
