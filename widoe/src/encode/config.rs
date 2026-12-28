pub use common::{
    DecoderBuffer, EncodedPacket, EncoderConfig, FrameDuration, NoQuality, NoSpeed, Quality, Rate, Sampling, Speed,
};

use super::adapter;
use crate::{
    encoders::common,
    error::Result,
    format::ContainerFormat,
    media::{Chroma, Frame, Matrix, VideoCodec},
};

pub trait VideoEncoder {
    fn codec(&self) -> VideoCodec;

    /// `avcC` or whatever else the muxer must store before the first packet; valid after the first [`send`](Self::send).
    fn codec_config(&self) -> Vec<u8>;

    /// Encodes one frame of the configured size, with the sampling and the bits per sample of the configuration.
    fn send(&mut self, frame: &Frame) -> Result<()>;

    fn receive(&mut self) -> Option<EncodedPacket>;

    fn flush(&mut self) -> Result<()>;

    /// Why this library encodes although the graphics card was asked for, `None` when it does what it was asked to. This
    /// is final after the first picture.
    fn refusal(&self) -> Option<&str> {
        None
    }
}

/// What the encoder of a codec can do, for a program that fills its lists and hides what has no effect.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct EncoderInfo {
    pub codec: VideoCodec,
    /// Those that [`mux`](super::mux) writes, the most usual one first. Encoding a file again writes only MP4 and Matroska of them.
    pub containers: Vec<ContainerFormat>,
    /// Bits of a sample that it writes; pictures of others are converted.
    pub bit_depths: &'static [u8],
    /// Layouts of chroma that it writes; [`to_sampling`](super::to_sampling) converts pictures of others.
    pub samplings: &'static [Sampling],
    /// Whether it writes red, green and blue as they are ([`EncoderConfig::is_rgb`]); `to_sampling` makes luma and chroma of
    /// them for all others.
    pub takes_rgb: bool,
    /// Whether it writes transparency ([`EncoderConfig::has_alpha`]); it is lost with all others.
    pub takes_alpha: bool,
    /// Width and height of the largest pictures.
    pub largest: (u32, u32),
    /// Pictures lose their last column or row when its number is odd.
    pub needs_even_size: bool,
    /// Every sample comes back as it was, whatever [`Rate`] is asked for.
    pub is_lossless: bool,
    /// Whether it follows a bit rate or a cap; it refuses them otherwise. Motion JPEG and VP8 have a coarsest setting and
    /// may stay above a low rate.
    pub obeys_bitrate: bool,
    /// Whether it can keep pictures small enough for the buffer of a player, [`EncoderConfig::decoder_buffer`].
    pub limits_buffer: bool,
    /// Whether [`EncoderConfig::for_old_players`] changes anything.
    pub has_old_form: bool,
    /// Speeds that differ; every other one is taken for the nearest slower one of these, or the slowest.
    pub speeds: &'static [Speed],
}

impl EncoderInfo {
    /// `None` when this build of the library does not encode it.
    pub fn of(codec: VideoCodec) -> Option<Self> {
        if !super::is_built(codec) {
            return None;
        }
        let info = common::EncoderInfo::of(adapter::codec_of(codec)?);
        Some(Self {
            codec,
            containers: info
                .containers
                .iter()
                .map(|&container| adapter::format_of(container))
                .collect(),
            bit_depths: info.bit_depths,
            samplings: info.samplings,
            takes_rgb: info.takes_rgb,
            takes_alpha: info.takes_alpha,
            largest: info.largest,
            needs_even_size: info.needs_even_size,
            is_lossless: info.is_lossless,
            obeys_bitrate: info.obeys_bitrate,
            limits_buffer: info.limits_buffer,
            has_old_form: info.has_old_form,
            speeds: info.speeds,
        })
    }

    /// Refuses a kind of rate that the encoder does not know.
    pub fn accepts(&self, rate: Rate) -> Result<()> {
        let known = adapter::codec_of(self.codec).map(common::EncoderInfo::of);
        known.map_or(Ok(()), |info| info.accepts(rate).map_err(adapter::error))
    }

    /// The bits of a sample to encode a picture of so many with: as many as the encoder can keep, or 8 when players that
    /// know only the first form of the codec have to show it.
    pub fn bit_depth_for(&self, old: u8, for_old_players: bool) -> u8 {
        /// Every encoder and every player knows it.
        const LEAST: u8 = 8;
        let fitting = self.bit_depths.iter().copied().filter(|&depth| depth <= old);
        fitting.max().filter(|_| !for_old_players).unwrap_or(LEAST)
    }

    /// The layout of chroma to encode pictures of another one in: 4:2:0, which every player knows, unless `keeps_chroma` asks
    /// for more or the encoder loses nothing, as nothing should be lost on the way to it then.
    pub fn sampling_for(&self, old: Chroma, keeps_chroma: bool, for_old_players: bool) -> Sampling {
        let whole = adapter::sampling_of(old);
        let wants_more = (keeps_chroma || self.is_lossless) && !for_old_players;
        if wants_more && self.samplings.contains(&whole) {
            whole
        } else {
            Sampling::Yuv420
        }
    }

    /// Whether pictures like this one can stay red, green and blue.
    pub fn keeps_rgb(&self, old: &Frame, for_old_players: bool) -> bool {
        self.takes_rgb && !for_old_players && old.color.matrix == Matrix::Identity && old.chroma == Chroma::Yuv444
    }

    /// Whether the transparency of pictures like this one can stay.
    pub const fn keeps_alpha(&self, old: &Frame, for_old_players: bool) -> bool {
        self.takes_alpha && !for_old_players && old.alpha.is_some()
    }

    /// Of all codecs that this build encodes.
    pub fn all() -> Vec<Self> {
        VideoCodec::ALL.into_iter().filter_map(Self::of).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoders_get_no_more_bits_than_there_are() {
        for info in EncoderInfo::all() {
            for old in 8..=16 {
                let new = info.bit_depth_for(old, false);
                assert!(new <= old && info.bit_depths.contains(&new), "{}: {new}", info.codec);
                assert_eq!(info.bit_depth_for(old, true), 8);
            }
        }
    }

    #[test]
    fn more_chroma_is_kept_without_loss_or_when_asked_for() {
        for info in EncoderInfo::all() {
            for (chroma, whole) in [
                (Chroma::Yuv420, Sampling::Yuv420),
                (Chroma::Yuv411, Sampling::Yuv422),
                (Chroma::Yuv444, Sampling::Yuv444),
            ] {
                let expected = if info.is_lossless { whole } else { Sampling::Yuv420 };
                assert_eq!(info.sampling_for(chroma, false, false), expected, "{}", info.codec);
                assert_eq!(info.sampling_for(chroma, true, true), Sampling::Yuv420);
                let asked = info.sampling_for(chroma, true, false);
                let has_it = info.samplings.contains(&whole);
                assert_eq!(asked, if has_it { whole } else { Sampling::Yuv420 }, "{}", info.codec);
            }
        }
    }
}
