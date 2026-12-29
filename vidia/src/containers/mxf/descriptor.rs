//! What descriptors tell about pictures and sound (SMPTE ST 377-1 annexes F and G).

use super::{aes3, klv::Label, metadata::Set};
use crate::media::{
    AudioCodec, ColorInfo, HdrInfo, Orientation, PixelAspect, Scanning, TrackKind, UNKNOWN_COLOR, VideoCodec,
    VideoTrack,
};

const ESSENCE_CONTAINER: u16 = 0x3004;
const PICTURE_ITEMS: std::ops::RangeInclusive<u16> = 0x3201..=0x32FF;
const FRAME_LAYOUT: u16 = 0x320C;
#[cfg(feature = "convert")]
const PICTURE_CODING: u16 = 0x3201;
const STORED_SIZE: (u16, u16) = (0x3203, 0x3202);
const SAMPLED_SIZE: (u16, u16) = (0x3205, 0x3204);
const DISPLAY_SIZE: (u16, u16) = (0x3209, 0x3208);
const ASPECT_RATIO: u16 = 0x320E;
const TRANSFER: u16 = 0x3210;
const PRIMARIES: u16 = 0x3219;
const EQUATIONS: u16 = 0x321A;
const COMPONENT_DEPTH: u16 = 0x3301;
const BLACK_LEVEL: u16 = 0x3304;
const WHITE_LEVEL: u16 = 0x3305;
const SOUND_ITEMS: std::ops::RangeInclusive<u16> = 0x3D01..=0x3DFF;
const SAMPLE_BITS: u16 = 0x3D01;
const SAMPLING_RATE: u16 = 0x3D03;
const SOUND_CODING: u16 = 0x3D06;
const CHANNELS: u16 = 0x3D07;

/// The part of a content package that an element belongs to, from the first byte of its number (SMPTE ST 379-1 table 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Item {
    /// Compound elements, pictures with the sound in them such as those of DV, count as pictures.
    Picture,
    Sound,
    Data,
}

impl Item {
    pub(super) const fn of(number: u32) -> Option<Self> {
        match number >> 24 {
            0x05 | 0x15 | 0x18 => Some(Self::Picture),
            0x06 | 0x16 => Some(Self::Sound),
            0x07 | 0x17 => Some(Self::Data),
            _ => None,
        }
    }

    /// Whether a descriptor may be that of such a track.
    pub(super) fn fits(self, descriptor: &Set<'_>) -> bool {
        let is_picture = descriptor.has_any(PICTURE_ITEMS);
        let is_sound = descriptor.has_any(SOUND_ITEMS);
        match self {
            Self::Picture => is_picture,
            Self::Sound => is_sound,
            Self::Data => !is_picture && !is_sound,
        }
    }
}

/// How essence is put into the generic container, byte 14 of its label.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Mapping {
    /// SMPTE ST 383
    Dv,
    /// SMPTE ST 384
    Uncompressed,
    /// Samples of SMPTE ST 382, of a wave file or as AES3 has them.
    Pcm,
    /// SMPTE ST 422
    Jpeg2000,
    /// SMPTE ST 2019-4
    Vc3,
    /// SMPTE ST 2037
    Vc1,
    /// SMPTE RDD 44
    Prores,
    /// Those of SMPTE ST 381 and ST 386, whose streams tell more than the label, and unknown ones.
    #[default]
    Stream,
}

impl Mapping {
    fn of(label: &Label) -> Self {
        /// Bytes 9 to 13: containers, the generic one.
        const GENERIC_CONTAINER: [u8; 5] = [0x0D, 1, 3, 1, 2];
        let [.., mapping, _, _] = *label;
        if label.get(8..13) != Some(&GENERIC_CONTAINER[..]) {
            return Self::Stream;
        }
        match mapping {
            0x02 => Self::Dv,
            0x05 => Self::Uncompressed,
            0x06 => Self::Pcm,
            0x0C => Self::Jpeg2000,
            0x11 => Self::Vc3,
            0x12 => Self::Vc1,
            0x1C => Self::Prores,
            _ => Self::Stream,
        }
    }

    /// The codec when the label alone tells, or the name to show for one that is not known.
    pub(super) const fn codec(self) -> VideoCodec {
        match self {
            Self::Dv => VideoCodec::Dv,
            Self::Uncompressed => VideoCodec::Other(*b"raw "),
            Self::Jpeg2000 => VideoCodec::Other(*b"mjp2"),
            Self::Vc3 => VideoCodec::Dnxhd,
            Self::Vc1 => VideoCodec::Vc1,
            Self::Prores => VideoCodec::Prores,
            Self::Pcm | Self::Stream => VideoCodec::Other(*b"mxf "),
        }
    }
}

/// What has to be known about a track to cut its essence into packets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Described {
    pub(super) mapping: Mapping,
    /// Of uncompressed sound: samples of each channel in a second, and bytes that all channels take for one.
    pub(super) samples: Option<(u32, u32)>,
    /// How MP4 names the coding of the pictures, where the label tells.
    #[cfg(feature = "convert")]
    pub(super) sample_name: Option<[u8; 4]>,
}

impl Described {
    fn of(mapping: Mapping) -> Self {
        Self {
            mapping,
            ..Self::default()
        }
    }
}

/// SMPTE RDD 44 table 5: the profiles of `ProRes`.
#[cfg(feature = "convert")]
fn sample_name(descriptor: &Set<'_>) -> Option<[u8; 4]> {
    /// Bytes 9 to 14.
    const PRORES: [u8; 6] = [4, 1, 2, 2, 3, 6];
    const PROFILES: [[u8; 4]; 6] = [*b"apco", *b"apcs", *b"apcn", *b"apch", *b"ap4h", *b"ap4x"];
    let label: &Label = descriptor.get(PICTURE_CODING)?.first_chunk()?;
    let [.., profile, _] = *label;
    let profile = usize::from(profile).checked_sub(1)?;
    PROFILES
        .get(profile)
        .copied()
        .filter(|_| label.get(8..14) == Some(&PRORES[..]))
}

/// `number` is that of the elements.
pub(super) fn describe(item: Item, number: u32, descriptor: Option<&Set<'_>>) -> (TrackKind, Described) {
    let label: Option<&Label> = descriptor.and_then(|set| set.get(ESSENCE_CONTAINER)?.first_chunk());
    let mapping = label.map_or(Mapping::Stream, Mapping::of);
    match item {
        Item::Picture => {
            let kind = TrackKind::Video(picture(descriptor, mapping));
            #[cfg_attr(not(feature = "convert"), expect(unused_mut, reason = "only copies need the name"))]
            let mut described = Described::of(mapping);
            #[cfg(feature = "convert")]
            {
                described.sample_name = descriptor.and_then(sample_name);
            }
            (kind, described)
        }
        Item::Sound => sound(number, descriptor, mapping),
        Item::Data => (TrackKind::Other, Described::of(mapping)),
    }
}

fn picture(descriptor: Option<&Set<'_>>, mapping: Mapping) -> VideoTrack {
    /// Layouts whose sizes are those of one field.
    const SEPARATE_FIELDS: u8 = 1;
    const SINGLE_FIELD: u8 = 2;
    const MIXED_FIELDS: u8 = 3;
    /// Both fields are from the same moment.
    const SEGMENTED_FRAME: u8 = 4;
    let layout = descriptor.and_then(|set| set.get(FRAME_LAYOUT)?.first().copied());
    let size = |(width, height): (u16, u16)| {
        let set = descriptor?;
        let size = (set.number(width)?, set.number(height)?);
        (size.0 > 0 && size.1 > 0).then_some(size)
    };
    let (width, height) = size(DISPLAY_SIZE)
        .or_else(|| size(SAMPLED_SIZE))
        .or_else(|| size(STORED_SIZE))
        .unwrap_or((0, 0));
    let height = match layout {
        Some(SEPARATE_FIELDS | SINGLE_FIELD | SEGMENTED_FRAME) => height.saturating_mul(2),
        _ => height,
    };
    let aspect = descriptor.and_then(|set| set.ratio(ASPECT_RATIO));
    VideoTrack {
        codec: mapping.codec(),
        width,
        height,
        orientation: Orientation::UPRIGHT,
        pixel_aspect: aspect.and_then(|aspect| PixelAspect::of_display(aspect, (width, height))),
        color: descriptor.map(color).unwrap_or_default(),
        hdr: HdrInfo::default(),
        // a full frame says nothing: interlaced pictures that are coded as frames are described like that too
        scanning: match layout {
            Some(SEPARATE_FIELDS | MIXED_FIELDS) => Some(Scanning::Interlaced { top_first: None }),
            Some(SEGMENTED_FRAME) => Some(Scanning::Progressive),
            _ => None,
        },
    }
}

/// Labels of SMPTE RDD 44 table 9 as the numbers of ITU-T H.273.
fn color(descriptor: &Set<'_>) -> ColorInfo {
    /// Bytes 9 to 12.
    const COLORS: [u8; 4] = [4, 1, 1, 1];
    let code = |tag: u16, wanted: u8| {
        let label: &Label = descriptor.get(tag)?.first_chunk()?;
        let [.., group, number, _, _] = *label;
        (label.get(8..12) == Some(&COLORS[..]) && group == wanted).then_some(number)
    };
    let transfer = match code(TRANSFER, 1) {
        Some(2) => 1,
        Some(9) => 14,
        Some(0x0A) => 16,
        Some(0x0B) => 18,
        _ => UNKNOWN_COLOR,
    };
    let matrix = match code(EQUATIONS, 2) {
        Some(1) => 6,
        Some(2) => 1,
        Some(6) => 9,
        _ => UNKNOWN_COLOR,
    };
    let primaries = match code(PRIMARIES, 3) {
        Some(1) => 6,
        Some(2) => 5,
        Some(3) => 1,
        Some(4) => 9,
        Some(6) => 12,
        _ => UNKNOWN_COLOR,
    };
    let highest = descriptor
        .number(COMPONENT_DEPTH)
        .and_then(|bits| 1_u32.checked_shl(bits)?.checked_sub(1));
    let is_full =
        descriptor.number(BLACK_LEVEL) == Some(0) && highest.is_some() && descriptor.number(WHITE_LEVEL) == highest;
    ColorInfo::from_h273(is_full, [primaries, transfer, matrix])
}

fn sound(number: u32, descriptor: Option<&Set<'_>>, mapping: Mapping) -> (TrackKind, Described) {
    let rate = descriptor.and_then(|set| set.ratio(SAMPLING_RATE));
    let sample_rate = rate.map_or(0, |(samples, seconds)| samples / seconds);
    let channels = descriptor.and_then(|set| set.number(CHANNELS)).unwrap_or(0);
    let bits = descriptor.and_then(|set| set.number(SAMPLE_BITS)).unwrap_or(0);
    let kind = TrackKind::Audio {
        codec: AudioCodec::Other,
        sample_rate,
        channels: u16::try_from(channels).unwrap_or(0),
    };
    let bytes = channels.checked_mul(bits.div_ceil(8)).filter(|&bytes| bytes > 0);
    let is_cuttable = |&bytes: &u32| {
        if aes3::is_aes3(number) {
            aes3::is_possible(bytes, channels)
        } else {
            mapping == Mapping::Pcm
        }
    };
    let samples =
        bytes.filter(|bytes| is_cuttable(bytes) && sample_rate > 0 && descriptor.is_some_and(is_uncompressed));
    let samples = samples.map(|bytes| (sample_rate, bytes));
    let mut described = Described::of(mapping);
    described.samples = samples;
    (kind, described)
}

/// Whether the samples lie there as they are, the lowest byte first (SMPTE ST 382 section 7.2.1).
fn is_uncompressed(descriptor: &Set<'_>) -> bool {
    /// Bytes 9 to 11, those of all codings of sound.
    const SOUND: [u8; 3] = [4, 2, 2];
    const UNCOMPRESSED: u8 = 1;
    /// Without a name for the coding, which `GStreamer` writes for PCM.
    const UNDEFINED: u8 = 0x7F;
    let label: Option<&Label> = descriptor.get(SOUND_CODING).and_then(|value| value.first_chunk());
    label.is_none_or(|label| {
        let [.., group, coding, _, _, _] = *label;
        label.get(8..11) != Some(&SOUND[..]) || (group == UNCOMPRESSED && matches!(coding, 0 | 1 | UNDEFINED))
    })
}
