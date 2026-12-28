//! What the start of a file tells, for the demuxer and for the decoder.

use alloc::format;
#[cfg(feature = "repair")]
use alloc::vec::Vec;

use crate::error::{Error, Result};

/// Samples of one channel in a frame.
pub(crate) const FRAME_SAMPLES: u64 = 1152;
/// Samples by which the filters of encoder and decoder delay the sound.
pub(crate) const DELAY: u64 = 481;
const SAMPLE_RATES: [u32; 4] = [44_100, 48_000, 37_800, 32_000];

/// What both versions tell about the sound.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Form {
    pub(crate) sample_rate: u32,
    pub(crate) channels: u16,
    pub(super) highest_band: u8,
    /// Bands may hold the middle and the difference of both channels.
    pub(super) may_join: bool,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Header7 {
    pub(crate) form: Form,
    pub(crate) frames: u64,
    /// Used ones of the last frame, when the length is exact.
    pub(crate) last_samples: Option<u64>,
    pub(super) has_intensity: bool,
    /// Every level is written out again within some frames.
    pub(super) can_seek_fast: bool,
}

impl Header7 {
    pub(crate) const BYTES: usize = 24;

    /// The words of the file have their lowest byte first.
    pub(crate) fn parse(data: &[u8], offset: u64) -> Result<Self> {
        let words = data.as_chunks().0;
        let Some(&[_magic, frames, format, _title, _album, ending]) = words.first_chunk() else {
            return Err(Error::damaged("the header of Musepack is too short", offset));
        };
        let [frames, format, ending] = [frames, format, ending].map(u32::from_le_bytes);
        let rate = SAMPLE_RATES.get((format >> 16 & 3) as usize);
        let last_samples = u64::from(ending >> 20 & 0x7ff);
        let is_exact = ending >> 31 != 0;
        if is_exact && last_samples > FRAME_SAMPLES {
            return Err(Error::damaged("the last frame of Musepack is too long", offset));
        }
        Ok(Self {
            form: Form {
                sample_rate: rate.copied().unwrap_or_default(),
                channels: 2,
                highest_band: (format >> 24 & 0x3f) as u8,
                may_join: format >> 30 & 1 != 0,
            },
            frames: frames.into(),
            last_samples: (is_exact && last_samples > 0).then_some(last_samples),
            has_intensity: format >> 31 != 0,
            can_seek_fast: ending >> 19 & 1 != 0,
        })
    }

    /// Samples to be played. A file that does not tell its exact length ends with its last frame.
    pub(crate) fn samples(&self) -> u64 {
        let all = self.frames * FRAME_SAMPLES;
        match self.last_samples {
            Some(last) => (all + last).saturating_sub(FRAME_SAMPLES),
            None => all.saturating_sub(DELAY),
        }
    }

    /// Frames of the file. The delay can move the end of the sound behind the last one that the header counts.
    pub(crate) fn all_frames(&self) -> u64 {
        let samples = self.samples();
        let decoded = if samples > 0 { samples + DELAY } else { 0 };
        decoded.div_ceil(FRAME_SAMPLES).max(self.frames)
    }

    /// The same header for another length.
    #[cfg(feature = "repair")]
    pub(crate) fn with_length(content: &[u8], frames: u32, last_samples: Option<u64>) -> Vec<u8> {
        let mut data = content.to_vec();
        if let [_, counted, _, _, _, ending, ..] = data.as_chunks_mut::<4>().0 {
            *counted = frames.to_le_bytes();
            let kept = u32::from_le_bytes(*ending) & !(0xfff << 20);
            let told = last_samples.map_or(0, |samples| 1 << 31 | (samples as u32 & 0x7ff) << 20);
            *ending = (kept | told).to_le_bytes();
        }
        data
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Header8 {
    pub(crate) form: Form,
    /// Of the whole stream, when it is known.
    pub(crate) samples: Option<u64>,
    /// Samples at the start that are not to be played.
    pub(crate) silence: u64,
    pub(crate) packet_frames: u64,
}

impl Header8 {
    const VERSION: u8 = 8;

    pub(crate) fn parse(content: &[u8], offset: u64) -> Result<Self> {
        let broken = || Error::damaged("the description of Musepack makes no sense", offset);
        let (version, rest) = content.split_first().ok_or_else(broken)?;
        if *version != Self::VERSION {
            return Err(Error::unsupported(format!("version {version} of Musepack")));
        }
        let (samples, rest) = split_number(rest).ok_or_else(broken)?;
        let (silence, rest) = split_number(rest).ok_or_else(broken)?;
        // 3 bits for the rate, 5 for the highest band, 4 for the channels, 1 for their coupling, 3 for the packets.
        let &[rate_and_band, channels_and_packets] = rest.first_chunk().ok_or_else(broken)?;
        let sample_rate = SAMPLE_RATES.get(usize::from(rate_and_band >> 5));
        Ok(Self {
            form: Form {
                sample_rate: *sample_rate.ok_or_else(broken)?,
                channels: u16::from(channels_and_packets >> 4) + 1,
                highest_band: (rate_and_band & 0x1f) + 1,
                may_join: channels_and_packets >> 3 & 1 != 0,
            },
            samples: (samples > 0).then_some(samples),
            silence,
            packet_frames: 1 << (2 * (channels_and_packets & 7)),
        })
    }

    /// The same description, which could be parsed, for another length.
    #[cfg(feature = "repair")]
    pub(crate) fn with_length(content: &[u8], samples: Option<u64>, silence: u64) -> Vec<u8> {
        let form = content
            .get(1..)
            .and_then(split_number)
            .and_then(|(_, rest)| split_number(rest))
            .map_or(&[][..], |(_, form)| form);
        let mut data = Vec::from([Self::VERSION]);
        data.extend(number(samples.unwrap_or(0)));
        data.extend(number(silence));
        data.extend(form);
        data
    }
}

/// A number as [`split_number`] reads it.
#[cfg(feature = "repair")]
pub(crate) fn number(value: u64) -> Vec<u8> {
    let mut bytes = Vec::from([(value & 0x7f) as u8]);
    let mut left = value >> 7;
    while left > 0 {
        bytes.insert(0, (left & 0x7f) as u8 | 0x80);
        left >>= 7;
    }
    bytes
}

/// A number in bytes that hold 7 bits each, and what follows it.
pub(crate) fn split_number(data: &[u8]) -> Option<(u64, &[u8])> {
    const MOST_BYTES: usize = 9;
    let len = 1 + data.iter().take(MOST_BYTES).position(|&byte| byte < 0x80)?;
    let (number, rest) = data.split_at_checked(len)?;
    let number = number
        .iter()
        .fold(0, |number, &byte| number << 7 | u64::from(byte & 0x7f));
    Some((number, rest))
}
