//! What the first packet of a logical stream says, and what the positions of its pages mean.

use crate::{
    containers::fourcc,
    media::{AudioCodec, Orientation, TimeBase, TrackKind, VideoCodec, VideoTrack},
    reader::ByteReader,
};

/// Units of the times in the headers of OGM files, 100 ns.
const OGM_TICKS: i64 = 10_000_000;

const DIRECT_SHOW_KEY: u8 = 8;
const COUNTING_VERSION: [u8; 3] = [3, 2, 1];
/// Set in the position of a page while no picture was left out of the display since the last one shown.
const VP8_SHOWN: u64 = 3 << 30;
const SOUND_HEADERS: [&[u8]; 5] = [b"\x01vorbis", b"\x03vorbis", b"\x05vorbis", b"OpusHead", b"OpusTags"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mapping {
    /// Position of the last key picture and the number of pictures behind it, which has this many bits.
    Theora {
        shift: u32,
        /// Since version 3.2.1 the pictures are counted with the one in question.
        counts_itself: bool,
    },
    Vp8,
    /// `DirectShow` formats of OGM files, every packet with a small header of its own.
    DirectShow,
    /// Positions are samples of sound.
    Sound,
    Other,
}

#[derive(Debug, Clone)]
pub(super) struct Header {
    pub(super) mapping: Mapping,
    pub(super) kind: TrackKind,
    pub(super) time_base: TimeBase,
}

fn video(codec: VideoCodec, width: u32, height: u32) -> TrackKind {
    TrackKind::Video(VideoTrack {
        codec,
        width,
        height,
        orientation: Orientation::UPRIGHT,
        pixel_aspect: None,
        color: Default::default(),
        hdr: Default::default(),
        scanning: None,
    })
}

fn time_base(seconds: u32, frames: u32) -> TimeBase {
    if seconds == 0 || frames == 0 {
        TimeBase::new(1, 1)
    } else {
        TimeBase::new(seconds, frames)
    }
}

fn theora(mut reader: ByteReader<'_>) -> Option<Header> {
    let u24 = |reader: &mut ByteReader<'_>| {
        let [high, middle, low] = reader.array::<3>().ok()?;
        Some(u32::from_be_bytes([0, high, middle, low]))
    };
    let [major, minor, revision] = reader.array().ok()?;
    // size in macroblocks
    reader.skip(4).ok()?;
    let (width, height) = (u24(&mut reader)?, u24(&mut reader)?);
    reader.skip(2).ok()?;
    let (frames, seconds) = (reader.u32_be().ok()?, reader.u32_be().ok()?);
    // shape of samples, colours and bit rate
    reader.skip(3 + 3 + 1 + 3).ok()?;
    let settings = reader.u16_be().ok()?;
    Some(Header {
        mapping: Mapping::Theora {
            shift: u32::from(settings >> 5 & 0x1F),
            counts_itself: [major, minor, revision] >= COUNTING_VERSION,
        },
        kind: video(VideoCodec::Theora, width, height),
        time_base: time_base(seconds, frames),
    })
}

fn vp8(mut reader: ByteReader<'_>) -> Option<Header> {
    // version, then the shape of samples behind the size
    reader.skip(2).ok()?;
    let (width, height) = (reader.u16_be().ok()?, reader.u16_be().ok()?);
    reader.skip(3 + 3).ok()?;
    let (frames, seconds) = (reader.u32_be().ok()?, reader.u32_be().ok()?);
    Some(Header {
        mapping: Mapping::Vp8,
        kind: video(VideoCodec::Vp8, u32::from(width), u32::from(height)),
        time_base: time_base(seconds, frames),
    })
}

fn direct_show(mut reader: ByteReader<'_>) -> Option<Header> {
    let codec = fourcc::codec_of(reader.array().ok()?);
    reader.skip(4).ok()?;
    let unit = i64::from_le_bytes(reader.array().ok()?);
    // samples in a unit, default length, size of the buffer and bits
    reader.skip(8 + 4 + 4 + 4).ok()?;
    let (width, height) = (reader.u32_le().ok()?, reader.u32_le().ok()?);
    let unit = u32::try_from(unit).unwrap_or(0);
    Some(Header {
        mapping: Mapping::DirectShow,
        kind: video(codec, width, height),
        time_base: time_base(unit, OGM_TICKS as u32),
    })
}

fn sound(codec: AudioCodec, sample_rate: u32, channels: u16) -> Header {
    Header {
        mapping: Mapping::Sound,
        kind: TrackKind::Audio {
            codec,
            sample_rate,
            channels,
        },
        time_base: time_base(1, sample_rate),
    }
}

impl Header {
    pub(super) fn parse(packet: &[u8]) -> Self {
        const OPUS_RATE: u32 = 48_000;
        let known = [
            (&b"\x80theora"[..], theora as fn(ByteReader<'_>) -> Option<Self>),
            (b"OVP80\x01", vp8),
            (b"\x01video\0\0\0", direct_show),
            (b"\x01vorbis", |mut reader| {
                reader.skip(size_of::<u32>()).ok()?;
                let channels = *reader.bytes(1).ok()?.first()?;
                Some(sound(AudioCodec::Other, reader.u32_le().ok()?, u16::from(channels)))
            }),
            (b"OpusHead", |mut reader| {
                let channels = *reader.bytes(2).ok()?.last()?;
                Some(sound(AudioCodec::Other, OPUS_RATE, u16::from(channels)))
            }),
            (b"\x7FFLAC", |mut reader| {
                const BEFORE_RATE: usize = 22;
                reader.skip(BEFORE_RATE).ok()?;
                // 20 bits of the rate, 3 of the channels but one
                let fields = reader.u32_be().ok()?;
                Some(sound(AudioCodec::Flac, fields >> 12, (fields >> 9 & 7) as u16 + 1))
            }),
            (b"Speex   ", |mut reader| {
                const BEFORE_RATE: usize = 28;
                const BEFORE_CHANNELS: usize = 8;
                reader.skip(BEFORE_RATE).ok()?;
                let rate = reader.u32_le().ok()?;
                reader.skip(BEFORE_CHANNELS).ok()?;
                let channels = u16::try_from(reader.u32_le().ok()?).ok()?;
                Some(sound(AudioCodec::Other, rate, channels))
            }),
            (b"\x01audio\0\0\0", |mut reader| {
                const BEFORE_RATE: usize = 16;
                const BEFORE_CHANNELS: usize = 16;
                reader.skip(BEFORE_RATE).ok()?;
                let rate = reader.u32_le().ok()?;
                reader.skip(BEFORE_CHANNELS).ok()?;
                let channels = *reader.bytes(1).ok()?.first()?;
                Some(sound(AudioCodec::Other, rate, u16::from(channels)))
            }),
        ];
        let header = known.iter().find_map(|(magic, parse)| {
            let rest = packet.strip_prefix(*magic)?;
            parse(ByteReader::new(rest, 0, "Ogg stream header"))
        });
        header.unwrap_or(Self {
            mapping: Mapping::Other,
            kind: TrackKind::Other,
            time_base: TimeBase::new(1, 1),
        })
    }
}

impl Mapping {
    pub(super) const fn is_video(self) -> bool {
        matches!(self, Self::Theora { .. } | Self::Vp8 | Self::DirectShow)
    }

    /// What stands in front of the data of a picture in OGM files, without the optional length.
    #[cfg(feature = "rewrite")]
    pub(super) const fn direct_show_header(is_key: bool) -> u8 {
        if is_key { DIRECT_SHOW_KEY } else { 0 }
    }

    /// Position of a page that ends with this picture, the opposite of `time`. `key` is the number of the last key
    /// picture.
    #[cfg(feature = "rewrite")]
    pub(super) fn position(self, time: i64, key: i64, is_shown: bool) -> u64 {
        const VP8_DISTANCE_AT: u32 = 3;
        const VP8_MOST_DISTANCE: u64 = (1 << 27) - 1;
        let number = u64::try_from(time).unwrap_or(0);
        let distance = number.saturating_sub(u64::try_from(key).unwrap_or(0));
        match self {
            Self::Theora { shift, counts_itself } => {
                let distance = distance.min((1 << shift) - 1);
                (number + u64::from(counts_itself) - distance) << shift | distance
            }
            Self::Vp8 => {
                let shown = if is_shown { VP8_SHOWN } else { 0 };
                (number + u64::from(is_shown)) << 32 | shown | distance.min(VP8_MOST_DISTANCE) << VP8_DISTANCE_AT
            }
            Self::DirectShow | Self::Sound | Self::Other => number,
        }
    }

    /// Number of the picture that a page position stands for.
    pub(super) fn time(self, granule: u64) -> Option<i64> {
        let time = match self {
            Self::Theora { shift, counts_itself } => {
                let count = (granule >> shift) + (granule & ((1 << shift) - 1));
                count.saturating_sub(u64::from(counts_itself))
            }
            // pictures so far, one more for those that are not shown
            Self::Vp8 => return Some((granule >> 32) as i64 - i64::from(granule & VP8_SHOWN == VP8_SHOWN)),
            Self::DirectShow | Self::Sound => granule,
            Self::Other => return None,
        };
        i64::try_from(time).ok()
    }

    /// Position behind the picture with this number; that of sound is there already.
    pub(super) const fn end(self, time: i64) -> i64 {
        match self {
            Self::Sound => time,
            _ => time.saturating_add(1),
        }
    }

    /// Splits a packet into its data and what its own header says about being a key picture; `None` for headers and
    /// comments.
    pub(super) fn payload(self, packet: &[u8]) -> Option<(usize, bool)> {
        const NOT_KEY: u8 = 0x40;
        match self {
            Self::Theora { .. } => {
                let first = packet.first().copied().unwrap_or(NOT_KEY);
                (first & 0x80 == 0).then_some((0, first & NOT_KEY == 0))
            }
            Self::Vp8 => {
                (!packet.starts_with(b"OVP80")).then(|| (0, packet.first().is_some_and(|first| first & 1 == 0)))
            }
            Self::DirectShow => {
                let &first = packet.first()?;
                let length = usize::from(first >> 6 | (first & 2) << 1);
                (first & 1 == 0).then_some((1 + length, first & DIRECT_SHOW_KEY != 0))
            }
            Self::Sound => (!SOUND_HEADERS.iter().any(|magic| packet.starts_with(magic))).then_some((0, true)),
            Self::Other => Some((0, true)),
        }
    }
}
