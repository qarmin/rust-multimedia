//! What each encoder can do. The checks of a configuration read the same data, so it cannot promise what is refused.

use crate::encoders::common::{
    Rate, Sampling,
    config::{Codec, Container, EncoderConfig, Error, Result, Speed},
};

const MAX_DIMENSION: u32 = 1 << 15;
const ANY_SIZE: (u32, u32) = (MAX_DIMENSION, MAX_DIMENSION);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderInfo {
    pub codec: Codec,
    /// Those of new files that hold it, the most usual one first.
    pub containers: &'static [Container],
    /// Bits of a sample that it writes; pictures of others have to be converted.
    pub bit_depths: &'static [u8],
    /// Layouts of chroma that it writes; pictures of others have to be converted.
    pub samplings: &'static [Sampling],
    /// Whether it writes red, green and blue as they are; pictures of others have to be converted.
    pub takes_rgb: bool,
    /// Whether it writes transparency; it is lost with all others.
    pub takes_alpha: bool,
    /// Width and height of the largest pictures.
    pub largest: (u32, u32),
    /// Pictures have to be even in both directions.
    pub needs_even_size: bool,
    /// Every sample comes back as it was, whatever quality is asked for.
    pub is_lossless: bool,
    /// Whether it can follow a bit rate or a cap. Motion JPEG and VP8 have a coarsest setting, so a low rate may be exceeded.
    pub obeys_bitrate: bool,
    /// Whether [`EncoderConfig::decoder_buffer`] can be set together with a bit rate.
    pub limits_buffer: bool,
    /// Whether it gets smaller files from [`EncoderConfig::reorder`].
    pub reorders: bool,
    /// Whether [`EncoderConfig::for_old_players`] changes anything.
    pub has_old_form: bool,
    /// Speeds that differ; every other one is taken for the nearest slower one of these, or the slowest.
    pub speeds: &'static [Speed],
}

impl EncoderInfo {
    pub const fn of(codec: Codec) -> &'static Self {
        const COMMON: EncoderInfo = EncoderInfo {
            codec: Codec::H264,
            containers: &[Container::Mp4, Container::Matroska],
            bit_depths: &[8],
            samplings: &[Sampling::Yuv420],
            takes_rgb: false,
            takes_alpha: false,
            largest: ANY_SIZE,
            needs_even_size: false,
            is_lossless: false,
            obeys_bitrate: true,
            limits_buffer: true,
            reorders: false,
            has_old_form: false,
            speeds: &[Speed::Slow],
        };
        match codec {
            Codec::H264 => &Self {
                containers: &[Container::Mp4, Container::Matroska, Container::Avi],
                speeds: &Speed::ALL,
                needs_even_size: true,
                reorders: true,
                has_old_form: true,
                ..COMMON
            },
            Codec::Hevc => &Self {
                codec: Codec::Hevc,
                bit_depths: &[8, 10],
                speeds: &Speed::ALL,
                needs_even_size: true,
                reorders: true,
                has_old_form: true,
                ..COMMON
            },
            Codec::Av1 => &Self {
                codec: Codec::Av1,
                bit_depths: &[8, 10],
                containers: &[Container::Mp4, Container::Matroska, Container::Ivf],
                speeds: &Speed::ALL,
                ..COMMON
            },
            Codec::Vp8 => &Self {
                codec: Codec::Vp8,
                speeds: &Speed::ALL,
                containers: &[Container::Matroska, Container::Mp4, Container::Ivf],
                largest: (16_383, 16_383),
                ..COMMON
            },
            Codec::Vp9 => &Self {
                codec: Codec::Vp9,
                bit_depths: &[8, 10],
                speeds: &Speed::ALL,
                containers: &[Container::Matroska, Container::Mp4, Container::Ivf],
                // more columns of tiles would be needed
                largest: (4096, MAX_DIMENSION),
                ..COMMON
            },
            Codec::Mjpeg => &Self {
                codec: Codec::Mjpeg,
                samplings: &Sampling::ALL,
                containers: &[Container::Avi, Container::Mp4, Container::Matroska],
                ..COMMON
            },
            Codec::Mpeg4 => &Self {
                codec: Codec::Mpeg4,
                containers: &[Container::Mp4, Container::Matroska, Container::Avi],
                largest: (8191, 8191),
                reorders: true,
                has_old_form: true,
                ..COMMON
            },
            Codec::Mpeg2 => &Self {
                codec: Codec::Mpeg2,
                containers: &[Container::Matroska, Container::Mp4, Container::Avi],
                largest: (16_383, 16_383),
                reorders: true,
                has_old_form: true,
                ..COMMON
            },
            Codec::Ffv1 => &Self {
                codec: Codec::Ffv1,
                bit_depths: &[8, 9, 10, 12, 14, 16],
                samplings: &Sampling::ALL,
                takes_rgb: true,
                takes_alpha: true,
                containers: &[Container::Matroska, Container::Avi, Container::Mp4],
                is_lossless: true,
                obeys_bitrate: false,
                limits_buffer: false,
                ..COMMON
            },
        }
    }

    /// Refuses a kind of rate that the encoder does not know.
    pub fn accepts(&self, rate: Rate) -> Result<()> {
        let refuse = |what: String| Err(Error::Unsupported(what));
        match rate {
            Rate::Bitrate(0) | Rate::Capped { max_bitrate: 0, .. } => refuse("bit rate of zero".to_owned()),
            Rate::Bitrate(_) | Rate::Capped { .. } if !self.obeys_bitrate => {
                refuse(format!("{} with a bit rate", self.codec))
            }
            Rate::Lossless if !self.is_lossless => refuse(format!("lossless {}", self.codec)),
            _ => Ok(()),
        }
    }
}

impl EncoderConfig {
    /// Refuses what the encoder of this codec cannot do; every one of them asks first.
    pub fn validate(&self, codec: Codec) -> Result<()> {
        let info = EncoderInfo::of(codec);
        let refuse = |what: String| Err(Error::Unsupported(what));
        let (width, height) = (self.width, self.height);
        if width == 0 || height == 0 || width > info.largest.0 || height > info.largest.1 {
            return refuse(format!("{codec} pictures of {width}x{height}"));
        }
        if info.needs_even_size && !(width.is_multiple_of(2) && height.is_multiple_of(2)) {
            return refuse(format!("{codec} with an odd width or height"));
        }
        if !info.bit_depths.contains(&self.bit_depth) {
            return refuse(format!("{codec} with samples of {} bits", self.bit_depth));
        }
        if !info.samplings.contains(&self.sampling) {
            return refuse(format!("{codec} in {}", self.sampling));
        }
        if self.is_rgb && !(info.takes_rgb && self.sampling == Sampling::Yuv444) {
            return refuse(format!("{codec} of red, green and blue in {}", self.sampling));
        }
        if self.has_alpha && !info.takes_alpha {
            return refuse(format!("{codec} with transparency"));
        }
        if self.frame_duration.numerator == 0 || self.frame_duration.denominator == 0 {
            return refuse("frame rate of zero".to_owned());
        }
        if self.keyframe_interval == 0 {
            return refuse("key frame distance of zero".to_owned());
        }
        info.accepts(self.rate)?;
        if let Some(buffer) = self.decoder_buffer {
            if !info.limits_buffer {
                return refuse(format!("{codec} for the buffer of a decoder"));
            }
            if self.rate.bits_per_second().is_none() {
                return refuse("the buffer of a decoder without a bit rate".to_owned());
            }
            if !buffer.is_sensible(self.frame_duration) {
                return refuse("a buffer of a decoder that is too small for a picture of average size".to_owned());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoders::common::DecoderBuffer;

    #[test]
    fn what_an_encoder_cannot_do_is_refused() {
        for codec in Codec::ALL {
            let info = EncoderInfo::of(codec);
            assert_eq!(info.codec, codec);
            assert!(!info.containers.is_empty() && !info.speeds.is_empty());
            let mut config = EncoderConfig::new(64, 48, 25);
            config.validate(codec).unwrap();
            config.rate = Rate::Bitrate(1000);
            assert_eq!(config.validate(codec).is_ok(), info.obeys_bitrate);
            config.decoder_buffer = Some(DecoderBuffer {
                bits: 1000,
                bits_per_second: 1000,
            });
            assert_eq!(config.validate(codec).is_ok(), info.limits_buffer);
            config.rate = Rate::default();
            assert!(config.validate(codec).is_err(), "nothing limits the bits");
            config.decoder_buffer = None;
            config.rate = Rate::Lossless;
            assert_eq!(config.validate(codec).is_ok(), info.is_lossless);
            config = EncoderConfig::new(63, 48, 25);
            assert_eq!(config.validate(codec).is_ok(), !info.needs_even_size);
            config = EncoderConfig::new(64, 48, 25);
            for depth in 0..=16 {
                config.bit_depth = depth;
                assert_eq!(config.validate(codec).is_ok(), info.bit_depths.contains(&depth));
            }
            config = EncoderConfig::new(64, 48, 25);
            for sampling in Sampling::ALL {
                config.sampling = sampling;
                assert_eq!(config.validate(codec).is_ok(), info.samplings.contains(&sampling));
            }
            config.is_rgb = true;
            assert_eq!(config.sampling, Sampling::Yuv444);
            assert_eq!(config.validate(codec).is_ok(), info.takes_rgb);
            config.sampling = Sampling::Yuv420;
            assert!(config.validate(codec).is_err());
            config = EncoderConfig::new(64, 48, 25);
            config.has_alpha = true;
            assert_eq!(config.validate(codec).is_ok(), info.takes_alpha);
            config = EncoderConfig::new(info.largest.0, info.largest.1, 25);
            config.validate(codec).unwrap();
            config.height += 2;
            assert!(config.validate(codec).is_err());
        }
    }
}
