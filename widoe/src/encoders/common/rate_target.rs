//! How good or how large the new video shall be.

use std::{fmt, str::FromStr};

use crate::encoders::common::rate::{MAX_QP, MIN_QP};

/// One point of quality is this many steps of the quantiser of H.264.
const QP_PER_POINT: f64 = 0.45;

/// From 1 (smallest) to 100 (best). The same number means about the same difference to the source for every codec.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Quality(u8);

impl Quality {
    pub const LOWEST: Self = Self(1);
    pub const HIGHEST: Self = Self(100);

    pub const fn new(points: u8) -> Option<Self> {
        if points >= Self::LOWEST.0 && points <= Self::HIGHEST.0 {
            Some(Self(points))
        } else {
            None
        }
    }

    /// The nearest one there is.
    pub const fn nearest(points: u8) -> Self {
        match Self::new(points) {
            Some(quality) => quality,
            None if points == 0 => Self::LOWEST,
            None => Self::HIGHEST,
        }
    }

    pub const fn points(self) -> u8 {
        self.0
    }

    /// The quantiser that it stands for, on the scale of H.264.
    pub fn qp(self) -> f64 {
        (MAX_QP - f64::from(self.0) * QP_PER_POINT).clamp(MIN_QP, MAX_QP)
    }

    pub fn of_qp(qp: f64) -> Self {
        Self::nearest(((MAX_QP - qp) / QP_PER_POINT).round().clamp(0.0, 100.0) as u8)
    }
}

impl Default for Quality {
    fn default() -> Self {
        Self(75)
    }
}

impl fmt::Display for Quality {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoQuality;

impl fmt::Display for NoQuality {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "a quality is a number from {} to {}",
            Quality::LOWEST,
            Quality::HIGHEST
        )
    }
}

impl std::error::Error for NoQuality {}

impl FromStr for Quality {
    type Err = NoQuality;

    fn from_str(text: &str) -> Result<Self, NoQuality> {
        text.parse().ok().and_then(Self::new).ok_or(NoQuality)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rate {
    Quality(Quality),
    /// This quality, but coarser wherever the video would take more than `max_bitrate` bits a second on average otherwise.
    Capped {
        quality: Quality,
        max_bitrate: u32,
    },
    /// As good as so many bits a second allow, on average over the whole video.
    Bitrate(u32),
    /// Samples that come back as they were, which few codecs can do.
    Lossless,
}

impl Default for Rate {
    fn default() -> Self {
        Self::Quality(Quality::default())
    }
}

impl From<Quality> for Rate {
    fn from(quality: Quality) -> Self {
        Self::Quality(quality)
    }
}

/// What a controller of the bit rate has to keep, see [`EncoderConfig::budget`](crate::encoders::common::EncoderConfig::budget).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Budget {
    pub bits_per_second: u32,
    /// The quantiser to begin with.
    pub first_qp: f64,
    /// No finer quantiser than that.
    pub finest_qp: f64,
}

impl Rate {
    /// The quality to encode with, or only to begin with when there is a budget.
    pub fn quality(self) -> Quality {
        match self {
            Self::Quality(quality) | Self::Capped { quality, .. } => quality,
            Self::Bitrate(_) => Quality::default(),
            Self::Lossless => Quality::HIGHEST,
        }
    }

    /// Bits a second that must not be exceeded on average.
    pub const fn bits_per_second(self) -> Option<u32> {
        match self {
            Self::Quality(_) | Self::Lossless => None,
            Self::Capped { max_bitrate, .. } => Some(max_bitrate),
            Self::Bitrate(bits) => Some(bits),
        }
    }

    /// The same with this share of the bits, where they are limited.
    pub fn with_share(self, share: f64) -> Self {
        let scaled = |bits: u32| (f64::from(bits) * share).max(1.0) as u32;
        match self {
            Self::Capped { quality, max_bitrate } => Self::Capped {
                quality,
                max_bitrate: scaled(max_bitrate),
            },
            Self::Bitrate(bits) => Self::Bitrate(scaled(bits)),
            other => other,
        }
    }

    /// The same, but never above so many bits a second.
    #[must_use]
    pub fn at_most(self, max_bitrate: u32) -> Self {
        match self {
            Self::Quality(quality) => Self::Capped { quality, max_bitrate },
            Self::Capped {
                quality,
                max_bitrate: old,
            } => Self::Capped {
                quality,
                max_bitrate: old.min(max_bitrate),
            },
            Self::Bitrate(bits) => Self::Bitrate(bits.min(max_bitrate)),
            Self::Lossless => Self::Lossless,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qualities_and_quantisers() {
        assert_eq!((Quality::new(0), Quality::new(101)), (None, None));
        assert_eq!(
            (Quality::nearest(0), Quality::nearest(200)),
            (Quality::LOWEST, Quality::HIGHEST)
        );
        for points in 1..=100 {
            let quality = Quality::new(points).unwrap();
            assert_eq!(quality.to_string().parse(), Ok(quality));
            assert_eq!(Quality::of_qp(quality.qp()), quality);
        }
        "0".parse::<Quality>().unwrap_err();
    }

    #[test]
    fn a_cap_joins_what_was_asked_for() {
        let quality = Quality::default();
        assert_eq!(
            Rate::from(quality).at_most(5),
            Rate::Capped {
                quality,
                max_bitrate: 5
            }
        );
        assert_eq!(Rate::Bitrate(9).at_most(5), Rate::Bitrate(5));
        assert_eq!(Rate::Bitrate(3).at_most(5), Rate::Bitrate(3));
        assert_eq!(
            Rate::Capped {
                quality,
                max_bitrate: 3
            }
            .at_most(5)
            .bits_per_second(),
            Some(3)
        );
    }
}
