//! What a track of sound is, told in a way that other containers can repeat.

use super::{
    framer::{Clock, Framer, Framing, Samples},
    settings::{Pcm, SoundSettings, Wave},
};
use crate::{
    codecs::{
        aac,
        sound::{ac3, dts, headers::adts_frame, vorbis},
    },
    containers::{
        Demuxer,
        rewrite::{BoxedRewrite, Grain},
    },
    media::{AudioCodec, Packet, Track, TrackKind},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SoundCodec {
    /// With its `AudioSpecificConfig`.
    Aac(Vec<u8>),
    /// MPEG-1 and MPEG-2, with the number of the layer.
    Mpeg(u8),
    /// With the content of the box that MP4 has for it, ETSI TS 102 366 annex F.
    Ac3([u8; 3]),
    Eac3([u8; 5]),
    /// With its `OpusHead`, RFC 7845 section 5.1.
    Opus(Vec<u8>),
    /// With its metadata from `fLaC` on.
    Flac(Vec<u8>),
    /// With the 24 bytes of its `ALACSpecificConfig`.
    Alac(Vec<u8>),
    /// With its three headers in the layout of Matroska.
    Vorbis(Vec<u8>),
    Dts,
    Pcm(Pcm),
    /// Anything else that a `WAVEFORMATEX` describes.
    Wave(Vec<u8>),
}

#[derive(Debug, Clone)]
pub(in crate::containers) struct SoundFormat {
    pub(in crate::containers) codec: SoundCodec,
    pub(in crate::containers) rate: u32,
    pub(in crate::containers) channels: u16,
    pub(super) framing: Framing,
    /// Samples at the start that count in the times of the old file, but are not shown.
    pub(super) lead: u32,
}

impl SoundFormat {
    /// Looks at the description of the track and at its first packets. `None` for sound that only its own container can
    /// describe.
    pub(super) fn find(track: &Track, demuxer: &BoxedRewrite<'_>) -> Option<Self> {
        const TAG_MPEG_LAYER_2: u16 = 0x50;
        const TAG_MPEG_LAYER_3: u16 = 0x55;
        const TAG_AAC: u16 = 0xFF;
        const TAG_AC3: u16 = 0x2000;
        const TAG_FLAC: u16 = 0xF1AC;
        let mut by_frames: &[Framing] = match track.kind {
            TrackKind::Video(_) => &[],
            // streams of private data in MPEG-TS may be sound without anything that says so
            TrackKind::Other => &[Framing::MPEG, Framing::AC3, Framing::ADTS, Framing::DTS],
            TrackKind::Audio { codec, .. } => match codec {
                AudioCodec::Aac => {
                    let found = Self::of_aac(&track.codec_config, Framing::Packets(Samples::Unknown));
                    return found.or_else(|| Self::of_unusual_aac(track));
                }
                AudioCodec::AacStream => &[Framing::ADTS],
                AudioCodec::Ac3 | AudioCodec::Ac3Stream => &[Framing::AC3],
                AudioCodec::Ac3Dvd => &[Framing::DVD_AC3],
                AudioCodec::Flac | AudioCodec::Opus | AudioCodec::Vorbis | AudioCodec::Dts => &[],
                AudioCodec::Mpeg | AudioCodec::MpegStream => &[Framing::MPEG],
                AudioCodec::Other => &[Framing::DTS, Framing::DVD_DTS, Framing::MPEG],
            },
        };
        if let Some(found) = Self::of_magic(&track.codec_config) {
            return Some(found);
        }
        let wave = match demuxer.sound_settings(track.id) {
            Some(SoundSettings::Named { bytes, lead }) => {
                return Self::of_magic(&bytes).map(|found| Self { lead, ..found });
            }
            Some(SoundSettings::Codec(codec)) => return Self::of_codec(codec, track),
            Some(SoundSettings::Vorbis(headers, blocks)) => {
                let found = Self::of_codec(SoundCodec::Vorbis(headers), track)?;
                return Some(Self {
                    framing: Framing::Packets(Samples::Vorbis(vorbis::Count::new(blocks))),
                    ..found
                });
            }
            Some(SoundSettings::Wave(bytes)) => Some(bytes),
            None => demuxer.stream_format(track.id),
        };
        let wave = wave.as_deref().and_then(|bytes| Some((bytes, Wave::parse(bytes)?)));
        if let Some((_, parsed)) = &wave {
            if let Some(codec) = parsed.plain_codec() {
                return Some(Self::new(codec, parsed.rate, parsed.channels));
            }
            if parsed.tag == TAG_FLAC {
                return Self::of_magic(&flac_metadata(parsed.extra));
            }
            by_frames = match parsed.tag {
                TAG_MPEG_LAYER_2 | TAG_MPEG_LAYER_3 => &[Framing::MPEG],
                TAG_AC3 => &[Framing::AC3],
                TAG_AAC if parsed.extra.len() >= 2 => {
                    return Self::of_aac(parsed.extra, Framing::Packets(Samples::Unknown));
                }
                TAG_AAC => &[Framing::ADTS],
                _ => &[],
            };
        }
        let found = by_frames.iter().filter_map(|&framing| {
            let (frame, skipped) = first_frame(track, framing, demuxer.boxed_clone())?;
            Some((Self::of_frame(&frame, framing)?, skipped))
        });
        let first = found.min_by_key(|&(_, skipped)| skipped).map(|(found, _)| found);
        first.or_else(|| {
            wave.map(|(bytes, parsed)| Self::new(SoundCodec::Wave(bytes.to_vec()), parsed.rate, parsed.channels))
        })
    }

    /// With packets that need no change.
    fn new(codec: SoundCodec, rate: u32, channels: u16) -> Self {
        let samples = match &codec {
            // the first number is that of samples in a frame
            SoundCodec::Alac(settings) => settings
                .first_chunk()
                .map_or(Samples::Unknown, |count| Samples::Fixed(u32::from_be_bytes(*count))),
            SoundCodec::Pcm(pcm) => Samples::Blocks(pcm.block(channels)),
            SoundCodec::Wave(format) => telephone_block(format).map_or(Samples::Unknown, Samples::Blocks),
            _ => Samples::Unknown,
        };
        Self {
            codec,
            rate,
            channels,
            framing: Framing::Packets(samples),
            lead: 0,
        }
    }

    /// `None` when the container does not tell what it is to sound like.
    fn of_codec(codec: SoundCodec, track: &Track) -> Option<Self> {
        let TrackKind::Audio {
            sample_rate, channels, ..
        } = track.kind
        else {
            return None;
        };
        (sample_rate > 0 && channels > 0).then(|| Self::new(codec, sample_rate, channels))
    }

    /// `AudioSpecificConfig`, ISO/IEC 14496-3 section 1.6.2.1.
    fn of_aac(config: &[u8], framing: Framing) -> Option<Self> {
        const SAMPLES: u32 = 1024;
        const SHORT_SAMPLES: u32 = 960;
        /// With `frameLengthFlag` right behind the channels.
        const PLAIN: std::ops::RangeInclusive<u8> = 1..=4;
        let &[first, second, ..] = config else { return None };
        let kind = first >> 3;
        let is_short = PLAIN.contains(&kind) && second >> 2 & 1 == 1;
        let (rate, channels) = aac::rate_and_channels(config)?;
        Some(Self {
            codec: SoundCodec::Aac(config.to_vec()),
            rate,
            // none are told by the sound itself
            channels: if channels == 0 { 2 } else { channels },
            framing: match framing {
                Framing::Packets(_) => Framing::Packets(Samples::Fixed(if is_short { SHORT_SAMPLES } else { SAMPLES })),
                framing @ Framing::Frames { .. } => framing,
            },
            lead: 0,
        })
    }

    /// Settings that begin with the name of the codec.
    fn of_magic(config: &[u8]) -> Option<Self> {
        const OPUS: &[u8] = b"OpusHead";
        const OPUS_RATE: u32 = 48_000;
        const FLAC: &[u8] = b"fLaC";
        const BLOCK_HEADER: usize = 4;
        if let Some(head) = config.strip_prefix(OPUS) {
            let &[_, channels, ..] = head else { return None };
            return Some(Self {
                codec: SoundCodec::Opus(config.to_vec()),
                rate: OPUS_RATE,
                channels: channels.into(),
                framing: Framing::Packets(Samples::Opus),
                lead: 0,
            });
        }
        let info = config.strip_prefix(FLAC)?.get(BLOCK_HEADER..)?;
        // STREAMINFO of RFC 9639 section 8.2
        let &[
            least_high,
            least_low,
            most_high,
            most_low,
            _,
            _,
            _,
            _,
            _,
            _,
            first,
            second,
            third,
            ..,
        ] = info
        else {
            return None;
        };
        let least = u32::from(u16::from_be_bytes([least_high, least_low]));
        let most = u32::from(u16::from_be_bytes([most_high, most_low]));
        Some(Self {
            codec: SoundCodec::Flac(config.to_vec()),
            rate: u32::from_be_bytes([0, first, second, third]) >> 4,
            channels: u16::from(third >> 1 & 7) + 1,
            framing: Framing::Packets(if least == most {
                Samples::Fixed(most)
            } else {
                Samples::Unknown
            }),
            lead: 0,
        })
    }

    /// With settings that say more than is understood here.
    fn of_unusual_aac(track: &Track) -> Option<Self> {
        let TrackKind::Audio {
            sample_rate, channels, ..
        } = track.kind
        else {
            return None;
        };
        (sample_rate > 0 && !track.codec_config.is_empty()).then(|| Self {
            codec: SoundCodec::Aac(track.codec_config.clone()),
            rate: sample_rate,
            channels,
            framing: Framing::Packets(Samples::Unknown),
            lead: 0,
        })
    }

    /// From the first frame of the sound.
    fn of_frame(frame: &[u8], framing: Framing) -> Option<Self> {
        let header = framing.parse(frame)?;
        let (codec, channels) = if frame.starts_with(&ac3::SYNC) {
            of_ac3(frame)?
        } else if let Some(core) = dts::Core::read(frame) {
            (SoundCodec::Dts, core.channels)
        } else if adts_frame(frame).is_some() {
            let &[_, _, format, rest, ..] = frame else { return None };
            // the profile counts from the first object type, the other fields are the same
            let bits = u16::from(format >> 6) + 1;
            let bits = bits << 11 | u16::from(format >> 2 & 0xF) << 7 | u16::from((format & 1) << 2 | rest >> 6) << 3;
            return Self::of_aac(&bits.to_be_bytes(), framing);
        } else {
            const MONO: u8 = 3;
            let &[_, flags, _, mode, ..] = frame else { return None };
            let layer = 4 - (flags >> 1 & 3);
            (SoundCodec::Mpeg(layer), if mode >> 6 == MONO { 1 } else { 2 })
        };
        Some(Self {
            codec,
            rate: header.rate,
            channels,
            framing,
            lead: 0,
        })
    }

    /// A sample of all channels when they are not coded, so that packets can be cut anywhere.
    pub(super) fn grain(&self) -> Option<Grain> {
        let bytes = match &self.codec {
            SoundCodec::Pcm(pcm) => pcm.block(self.channels),
            SoundCodec::Wave(format) => telephone_block(format)?,
            _ => return None,
        };
        Some(Grain { ticks: 1, bytes })
    }

    pub(super) fn framer(&self) -> Option<Framer> {
        matches!(self.framing, Framing::Frames { .. }).then(|| Framer::new(self.framing, self.rate))
    }

    pub(super) fn clock(&self) -> Option<(Clock, Samples)> {
        match self.framing {
            Framing::Packets(
                samples @ (Samples::Fixed(_) | Samples::Opus | Samples::Vorbis(..) | Samples::Blocks(_)),
            ) => Some((Clock::new(0), samples)),
            _ => None,
        }
    }
}

fn telephone_block(format: &[u8]) -> Option<usize> {
    Wave::parse(format)?.telephone_block()
}

/// `STREAMINFO` alone as metadata of a whole stream, RFC 9639 section 8.
pub(in crate::containers) fn flac_metadata(info: &[u8]) -> Vec<u8> {
    /// The last block, its type and its length.
    const HEADER: [u8; 4] = [0x80, 0, 0, 34];
    let info = info.get(..usize::from(HEADER[3])).unwrap_or(info);
    [b"fLaC", &HEADER, info].concat()
}

/// The settings that MP4 repeats from the header of a frame, and the number of channels.
fn of_ac3(frame: &[u8]) -> Option<(SoundCodec, u16)> {
    /// Channels in front and behind, by `acmod`.
    const CHANNELS: [u16; 8] = [2, 1, 2, 3, 3, 4, 4, 5];
    const KILOBIT: usize = 1000;
    let &[_, _, _, _, codes, version, mode, more, ..] = frame else {
        return None;
    };
    let is_enhanced = version >> 3 > ac3::NEWEST_AC3;
    let id = u32::from(version >> 3);
    if is_enhanced {
        let header = crate::codecs::sound::headers::ac3_frame(frame)?;
        let (acmod, lfe) = (codes >> 1 & 7, u16::from(codes & 1));
        let bits = frame.len() * 8 * header.rate as usize / header.samples as usize;
        let rate = (bits / KILOBIT) as u64 & 0x1FFF;
        // one independent stream without others that depend on it
        let content = u64::from(codes >> 6) << 22 | u64::from(id) << 17 | u64::from(acmod) << 9 | u64::from(lfe) << 8;
        let [_, _, _, bytes @ ..] = (rate << 27 | content).to_be_bytes();
        return Some((SoundCodec::Eac3(bytes), CHANNELS.get(usize::from(acmod))? + lfe));
    }
    let acmod = mode >> 5;
    // levels of the mix that only some modes have stand in front of the flag
    let levels = [acmod & 1 == 1 && acmod != 1, acmod & 4 != 0, acmod == 2];
    let skipped = 3 + 2 * levels.iter().filter(|&&has_level| has_level).count();
    let lfe = u16::from_be_bytes([mode, more]) << skipped >> 15;
    let bits = u32::from(codes >> 6) << 22
        | id << 17
        | u32::from(version & 7) << 14
        | u32::from(acmod) << 11
        | u32::from(lfe) << 10
        | u32::from(codes >> 1 & 0x1F) << 5;
    let [_, bytes @ ..] = bits.to_be_bytes();
    Some((SoundCodec::Ac3(bytes), CHANNELS.get(usize::from(acmod))? + lfe))
}

/// The first whole frame of a track, if there are more like it and little else, and the bytes that belong to none.
fn first_frame<'a>(
    track: &Track,
    framing: Framing,
    mut demuxer: Box<dyn Demuxer<'a> + Send + 'a>,
) -> Option<(Vec<u8>, usize)> {
    const MOST_PACKETS: usize = 200;
    const ENOUGH: usize = 3;
    demuxer.seek(track.id, 0).ok()?;
    let mut framer = Framer::new(framing, 1);
    let packets = std::iter::from_fn(|| demuxer.next_packet().transpose());
    let packets = packets.flatten().filter(|packet: &Packet<'_>| packet.track == track.id);
    let mut frames = Vec::new();
    for packet in packets.take(MOST_PACKETS) {
        frames.extend(framer.whole_frames(&packet.data));
        if frames.len() >= ENOUGH {
            break;
        }
    }
    let bytes: usize = frames.iter().map(Vec::len).sum();
    let first = frames.into_iter().next()?;
    (framer.skipped <= bytes).then_some((first, framer.skipped))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_tell_the_format() {
        // 44100 Hz, two channels, low complexity
        let adts = [0xFF, 0xF1, 0x50, 0x80, 0x01, 0xDF, 0xFC, 0, 0, 0, 0, 0, 0, 0];
        let format = SoundFormat::of_frame(&adts, Framing::ADTS).unwrap();
        assert_eq!(format.codec, SoundCodec::Aac(vec![0x12, 0x10]));
        assert_eq!((format.rate, format.channels), (44_100, 2));
        // 448 kbit/s, 48 kHz, five channels and one for low frequencies
        let mut frame = vec![0; 1792];
        frame[..8].copy_from_slice(&[0x0B, 0x77, 0, 0, 0x1E, 0x40, 0xE1, 0]);
        let format = SoundFormat::of_frame(&frame, Framing::AC3).unwrap();
        assert_eq!((format.rate, format.channels), (48_000, 6));
        assert_eq!(format.codec, SoundCodec::Ac3([0x10, 0x3D, 0xE0]));
        let format = SoundFormat::of_frame(&[0xFF, 0xFB, 0x90, 0xC0], Framing::MPEG).unwrap();
        assert_eq!((format.codec, format.channels), (SoundCodec::Mpeg(3), 1));
    }
}
