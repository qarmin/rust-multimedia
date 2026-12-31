//! Reading frames of sound that nothing describes any more.

use super::{aac, ac3, frames, headers};
use crate::{codecs::aac::RATES, media::AudioCodec};

/// A codec with the settings that decide where its frames end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    Aac(aac::Config),
    Ac3,
    Mpeg,
    Amr { is_wide: bool },
}

/// What all frames of a track have in common.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    Aac(aac::Shape),
    Ac3 {
        is_enhanced: bool,
        rate: u32,
        channels: u16,
    },
    Mpeg {
        rate: u32,
        channels: u16,
    },
    Amr {
        is_wide: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Frame {
    pub(crate) bytes: usize,
    pub(crate) samples: u32,
    pub(crate) kind: Kind,
}

/// Settings to try, and the rates of the sound that they may stand for, the most common ones first.
pub(crate) const FORMATS: [(Format, &[u32]); 11] = [
    (aac_of(4), &[44_100, 48_000]),
    (aac_of(7), &[24_000, 22_050]),
    (aac_of(5), &[32_000]),
    (aac_of(8), &[16_000, 12_000, 11_025]),
    (aac_of(11), &[8000, 7350]),
    (aac_of(0), &[96_000, 88_200]),
    (aac_of(2), &[64_000]),
    (Format::Ac3, &[]),
    (Format::Mpeg, &[]),
    (Format::Amr { is_wide: false }, &[8000]),
    (Format::Amr { is_wide: true }, &[16_000]),
];

const fn aac_of(frequency: usize) -> Format {
    Format::Aac(aac::Config::low_complexity(frequency))
}

impl Format {
    pub(crate) fn of_aac(config: &[u8]) -> Option<Self> {
        aac::Config::parse(config).map(Self::Aac)
    }

    /// Whether a few frames in a row can hardly be an accident.
    pub(crate) const fn is_distinct(&self) -> bool {
        matches!(self, Self::Aac(_) | Self::Ac3)
    }

    /// The frame at the start of the data, whatever comes behind it.
    pub(crate) fn frame(&self, data: &[u8]) -> Option<Frame> {
        match self {
            Self::Aac(config) => aac_frame(config, data),
            Self::Ac3 => ac3_frame(data),
            Self::Mpeg => mpeg_frame(data),
            &Self::Amr { is_wide } => amr_frame(is_wide, data),
        }
    }
}

fn aac_frame(config: &aac::Config, data: &[u8]) -> Option<Frame> {
    const SAMPLES: u32 = 1024;
    /// 6144 bits for each of eight channels.
    const LONGEST: usize = 6144;
    let block = aac::read(config, data.get(..LONGEST).unwrap_or(data)).ok()?;
    block.shape.configuration()?;
    Some(Frame {
        bytes: block.bytes,
        samples: SAMPLES,
        kind: Kind::Aac(block.shape),
    })
}

fn ac3_frame(data: &[u8]) -> Option<Frame> {
    let header = headers::ac3_frame(data)?;
    let frame = data.get(..header.bytes)?;
    let ac3::Description { content, channels } = ac3::describe(frame)?;
    frames::check_ac3(frame).ok()?;
    Some(Frame {
        bytes: header.bytes,
        samples: header.samples,
        kind: Kind::Ac3 {
            is_enhanced: matches!(content, ac3::Content::Enhanced(_)),
            rate: header.rate,
            channels,
        },
    })
}

fn mpeg_frame(data: &[u8]) -> Option<Frame> {
    const ONE_CHANNEL: u8 = 3;
    let header = headers::mpeg_frame(data)?;
    let mode = data.get(3)? >> 6;
    (header.bytes <= data.len()).then_some(Frame {
        bytes: header.bytes,
        samples: header.samples,
        kind: Kind::Mpeg {
            rate: header.rate,
            channels: if mode == ONE_CHANNEL { 1 } else { 2 },
        },
    })
}

/// 3GPP TS 26.101 and 26.201 in the storage format of RFC 4867 section 5.3.
fn amr_frame(is_wide: bool, data: &[u8]) -> Option<Frame> {
    const NARROW: [usize; 9] = [13, 14, 16, 18, 20, 21, 27, 32, 6];
    const WIDE: [usize; 10] = [18, 24, 33, 37, 41, 47, 51, 59, 61, 6];
    const NO_DATA: usize = 15;
    const PADDING: u8 = 0b1000_0011;
    const IS_GOOD: u8 = 0b100;
    const NARROW_SAMPLES: u32 = 160;
    let &header = data.first()?;
    if header & PADDING != 0 || header & IS_GOOD == 0 {
        return None;
    }
    let sizes: &[usize] = if is_wide { &WIDE } else { &NARROW };
    let mode = usize::from(header >> 3);
    let bytes = if mode == NO_DATA { 1 } else { *sizes.get(mode)? };
    (bytes <= data.len()).then_some(Frame {
        bytes,
        samples: NARROW_SAMPLES << u32::from(is_wide),
        kind: Kind::Amr { is_wide },
    })
}

impl Kind {
    pub(crate) const fn codec(&self) -> AudioCodec {
        match self {
            Self::Aac(_) => AudioCodec::Aac,
            Self::Ac3 { .. } => AudioCodec::Ac3,
            Self::Mpeg { .. } => AudioCodec::Mpeg,
            Self::Amr { .. } => AudioCodec::Other,
        }
    }

    pub(crate) const fn channels(&self) -> u16 {
        match self {
            Self::Aac(shape) => shape.channels,
            Self::Ac3 { channels, .. } | Self::Mpeg { channels, .. } => *channels,
            Self::Amr { .. } => 1,
        }
    }

    /// `None` when the frames do not tell.
    pub(crate) const fn rate(&self) -> Option<u32> {
        match self {
            Self::Ac3 { rate, .. } | Self::Mpeg { rate, .. } => Some(*rate),
            Self::Aac(_) | Self::Amr { .. } => None,
        }
    }

    /// `AudioSpecificConfig` of AAC with low complexity at this rate, nothing for other codecs.
    pub(crate) fn config(&self, rate: u32) -> Vec<u8> {
        const LOW_COMPLEXITY: u16 = 2;
        let Self::Aac(shape) = self else { return Vec::new() };
        let index = RATES.iter().position(|&known| known == rate).unwrap_or(0) as u16;
        let channels = shape.configuration().unwrap_or(0);
        (LOW_COMPLEXITY << 11 | index << 7 | u16::from(channels) << 3)
            .to_be_bytes()
            .to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_end_where_their_codec_says() {
        // one channel and two channels without anything to hear
        let mono = [0, 0, 0, 0b0000_0111, 0xAB];
        let frame = FORMATS[0].0.frame(&mono).unwrap();
        assert_eq!((frame.bytes, frame.samples, frame.kind.channels()), (4, 1024, 1));
        assert_eq!(frame.kind.config(44_100), [0x12, 0x08]);
        assert_eq!(FORMATS[0].0.frame(&[0xE0; 9]), None, "no channel");
        let speech = [[0x3C; 32], [0x04; 32]].concat();
        let narrow = Format::Amr { is_wide: false };
        assert_eq!(narrow.frame(&speech).unwrap().bytes, 32);
        assert_eq!(narrow.frame(&speech[32..]).unwrap().bytes, 13);
        assert_eq!(narrow.frame(&speech[..31]), None);
    }
}
