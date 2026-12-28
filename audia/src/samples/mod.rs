//! Decoded sound: the native samples of a codec and their conversion to `f32`, `i16` or `i32`, to fewer channels and to another sample rate.

mod buffer;
mod channels;
mod conceal;
mod convert;
mod mix;
mod resample;

use core::{fmt, time::Duration};

pub use buffer::{AudioBuffer, Channel};
pub use channels::{Channels, Speakers};
pub(crate) use conceal::Concealer;
pub use convert::Sample;
pub(crate) use mix::Mixer;
pub use mix::{MixDown, MixMatrix};
pub use resample::Resampler;
pub(crate) use resample::{Ratio, check_rate};
#[cfg(feature = "fingerprint")]
pub(crate) use resample::{bessel, dot, sinc, window};

/// What a decoder produces before any conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum SampleFormat {
    /// Signed integers with this many significant bits, 1 to 32, kept in the low bits of an `i32`.
    Int { bits: u8 },
    /// Full scale is -1.0 to 1.0.
    F32,
    /// Full scale is -1.0 to 1.0.
    F64,
}

impl SampleFormat {
    pub const I16: Self = Self::Int { bits: 16 };
    pub(crate) const MAX_INT_BITS: u8 = 32;

    /// Bytes of one sample in [`AudioBuffer::write_bytes`]; integers take whole bytes.
    pub const fn bytes(self) -> usize {
        match self {
            Self::Int { bits } => bits.div_ceil(8) as usize,
            Self::F32 => 4,
            Self::F64 => 8,
        }
    }
}

impl fmt::Display for SampleFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int { bits } => write!(f, "s{bits}"),
            Self::F32 => f.write_str("f32"),
            Self::F64 => f.write_str("f64"),
        }
    }
}

/// What a block of samples needs to be understood. Any block may bring a new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AudioSpec {
    /// Samples of one channel per second, never 0.
    pub sample_rate: u32,
    pub channels: Channels,
    pub format: SampleFormat,
}

impl AudioSpec {
    /// Time that `samples` of one channel take.
    pub fn time_of(&self, samples: u64) -> Duration {
        samples_to_time(samples, self.sample_rate)
    }
}

impl fmt::Display for AudioSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} Hz {} {}", self.sample_rate, self.channels, self.format)
    }
}

pub(crate) fn samples_to_time(samples: u64, sample_rate: u32) -> Duration {
    const NANOS: u128 = 1_000_000_000;
    let rate = u128::from(sample_rate.max(1));
    let nanos = u128::from(samples) * NANOS / rate;
    Duration::new((nanos / NANOS) as u64, (nanos % NANOS) as u32)
}

pub(crate) fn time_to_samples(time: Duration, sample_rate: u32) -> u64 {
    const NANOS: u128 = 1_000_000_000;
    let samples = (time.as_nanos() * u128::from(sample_rate) + NANOS / 2) / NANOS;
    u64::try_from(samples).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_and_samples_convert_back() {
        for samples in [0, 1, 44_099, 44_100, 123_456_789_012] {
            assert_eq!(time_to_samples(samples_to_time(samples, 44_100), 44_100), samples);
        }
        assert_eq!(samples_to_time(66_150, 44_100), Duration::from_millis(1500));
    }
}
