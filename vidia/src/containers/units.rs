//! Cutting coded video with start codes into access units.

use crate::{
    codecs::order::pictures::{Pictures, may_come_in_any_order},
    media::VideoCodec,
};

pub(super) const START_CODE: &[u8] = &[0, 0, 1];
/// Bytes behind a start code that tell what the unit is.
#[cfg(any(feature = "mpegts", feature = "mpegps"))]
const UNIT_HEAD: usize = 6;
/// Set in the first byte of an H.264 slice when `first_mb_in_slice` is zero, and in that of an HEVC slice as
/// `first_slice_segment_in_pic_flag`.
const FIRST_SLICE: u8 = 0x80;
/// `nal_unit_type` of a sequence parameter set.
const H264_SEQUENCE: u8 = 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UnitRole {
    /// Data of a picture, which belongs to the picture before it unless it begins a new one.
    Slice {
        starts_picture: bool,
        is_key: bool,
    },
    /// May only stand before the first slice of an access unit.
    Leading {
        /// Settings that decoding can start with.
        has_settings: bool,
    },
    Other,
}

const SETTINGS: UnitRole = UnitRole::Leading { has_settings: true };
const LEADING: UnitRole = UnitRole::Leading { has_settings: false };

const fn picture(is_key: bool) -> UnitRole {
    UnitRole::Slice {
        starts_picture: true,
        is_key,
    }
}

/// Role of a unit from its first bytes, the start code left out.
pub(super) fn role(codec: VideoCodec, unit: &[u8]) -> UnitRole {
    match codec {
        VideoCodec::Hevc => hevc_role(unit),
        VideoCodec::Mpeg1 | VideoCodec::Mpeg2 => mpeg2_role(unit),
        VideoCodec::Mpeg4Part2 => mpeg4_role(unit),
        VideoCodec::Vc1 => vc1_role(unit),
        _ => h264_role(unit),
    }
}

fn h264_role(unit: &[u8]) -> UnitRole {
    const SLICE: u8 = 1;
    const SLICE_HEADERS: u8 = 2;
    const IDR: u8 = 5;
    match unit {
        [header, first, ..] if matches!(header & 0x1F, SLICE | SLICE_HEADERS | IDR) => UnitRole::Slice {
            starts_picture: first & FIRST_SLICE != 0,
            is_key: header & 0x1F == IDR,
        },
        [header, ..] if header & 0x1F == H264_SEQUENCE => SETTINGS,
        // supplemental information, parameters of pictures and the delimiter
        [header, ..] if (6..=9).contains(&(header & 0x1F)) => LEADING,
        _ => UnitRole::Other,
    }
}

/// Takes a number in Exp-Golomb code from the front of the bits.
const fn take_number(bits: &mut u64) -> u64 {
    let zeros = bits.leading_zeros();
    if zeros > 15 {
        *bits = 0;
        return 0;
    }
    let length = 2 * zeros + 1;
    let number = (*bits >> (u64::BITS - length)) - 1;
    *bits <<= length;
    number
}

fn first_bits(bytes: &[u8]) -> u64 {
    let mut head = [0; 8];
    for (to, from) in head.iter_mut().zip(bytes) {
        *to = *from;
    }
    u64::from_be_bytes(head)
}

/// Whether the pictures of an H.264 stream are three pictures of one colour each, when this unit tells.
fn separate_planes(unit: &[u8]) -> Option<bool> {
    /// The only other one with 4:4:4 is that for intra pictures with CAVLC.
    const HIGH_444_PREDICTIVE: u8 = 244;
    const CAVLC_444_INTRA: u8 = 44;
    const YUV_444: u64 = 3;
    match unit {
        [header, HIGH_444_PREDICTIVE | CAVLC_444_INTRA, _, _, rest @ ..] if header & 0x1F == H264_SEQUENCE => {
            let mut bits = first_bits(rest);
            let _number = take_number(&mut bits);
            Some(take_number(&mut bits) == YUV_444 && bits.leading_ones() > 0)
        }
        [header, ..] => (header & 0x1F == H264_SEQUENCE).then_some(false),
        [] => None,
    }
}

/// `colour_plane_id` of a slice.
fn colour_plane(unit: &[u8]) -> u64 {
    let mut bits = first_bits(unit.get(1..).unwrap_or_default());
    for _first_macroblock_kind_and_picture_set in 0..3 {
        take_number(&mut bits);
    }
    bits >> (u64::BITS - 2)
}

fn hevc_role(unit: &[u8]) -> UnitRole {
    let [header, second, rest @ ..] = unit else {
        return UnitRole::Other;
    };
    let layer = (header & 1) << 5 | second >> 3;
    match header >> 1 & 0x3F {
        _ if layer > 0 => UnitRole::Other,
        kind @ 0..=31 => UnitRole::Slice {
            starts_picture: rest.first().is_some_and(|first| first & FIRST_SLICE != 0),
            is_key: (16..=23).contains(&kind),
        },
        32 | 33 => SETTINGS,
        // parameters of pictures, the delimiter and supplemental information before a picture
        34 | 35 | 39 => LEADING,
        _ => UnitRole::Other,
    }
}

fn mpeg2_role(unit: &[u8]) -> UnitRole {
    const INTRA: u8 = 1;
    match unit {
        [0, _, second, ..] => picture(second >> 3 & 7 == INTRA),
        [0xB3, ..] => SETTINGS,
        [0xB8, ..] => LEADING,
        _ => UnitRole::Other,
    }
}

fn mpeg4_role(unit: &[u8]) -> UnitRole {
    match unit {
        [0xB6, first, ..] => picture(first >> 6 == 0),
        [0xB0 | 0xB5 | 0..=0x2F, ..] => SETTINGS,
        [0xB3, ..] => LEADING,
        _ => UnitRole::Other,
    }
}

fn vc1_role(unit: &[u8]) -> UnitRole {
    match unit {
        // the header of a picture is too different from stream to stream; entry points mark the key frames
        [0x0D, ..] => picture(false),
        [0x0F, ..] => SETTINGS,
        [0x0E, ..] => LEADING,
        _ => UnitRole::Other,
    }
}

/// The coding extension of an MPEG-2 picture says that it is one field.
fn is_field(unit: &[u8]) -> bool {
    const CODING_EXTENSION: u8 = 8;
    const FRAME: u8 = 3;
    matches!(unit, [0xB5, first, _, last, ..] if first >> 4 == CODING_EXTENSION && last & 3 != FRAME)
}

/// Where the unit with a start code at `start` begins: its start code may have one more zero.
pub(super) fn unit_start(codec: VideoCodec, data: &[u8], start: usize) -> usize {
    let has_long_code = matches!(codec, VideoCodec::H264 | VideoCodec::Hevc)
        && start.checked_sub(1).and_then(|before| data.get(before)) == Some(&0);
    start - usize::from(has_long_code)
}

/// What is known of a finished access unit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct AccessUnit {
    pub(super) has_picture: bool,
    pub(super) is_key: bool,
    pub(super) has_settings: bool,
}

/// Follows the units of a stream.
#[derive(Debug, Clone)]
pub(super) struct Cutter {
    codec: VideoCodec,
    current: AccessUnit,
    /// Pictures of single fields in the access unit, of which two belong together.
    fields: u32,
    /// Every colour of an H.264 picture has slices of its own, which begin at the first macroblock.
    separate_planes: bool,
    /// Of an H.264 stream whose slices may come in any order.
    pictures: Option<Box<Pictures>>,
}

impl Cutter {
    pub(super) fn new(codec: VideoCodec) -> Self {
        Self {
            codec,
            current: AccessUnit::default(),
            fields: 0,
            separate_planes: false,
            pictures: None,
        }
    }

    #[cfg(any(
        feature = "h264",
        feature = "hevc",
        feature = "mpeg2",
        feature = "mpeg4",
        feature = "vc1"
    ))]
    /// For an access unit further on in the same stream.
    pub(super) fn anew(&self) -> Self {
        Self {
            separate_planes: self.separate_planes,
            pictures: self.pictures.clone(),
            ..Self::new(self.codec)
        }
    }

    /// How many bytes behind the start code tell what the unit is.
    #[cfg(any(feature = "mpegts", feature = "mpegps"))]
    pub(super) fn head_length(&self, unit: &[u8]) -> usize {
        if self.pictures.is_some() || self.codec == VideoCodec::H264 && may_come_in_any_order(unit) {
            crate::codecs::order::pictures::HEAD
        } else {
            UNIT_HEAD
        }
    }

    /// Returns the access unit before this unit if a new one begins with it.
    pub(super) fn observe(&mut self, unit: &[u8]) -> Option<AccessUnit> {
        let mut role = role(self.codec, unit);
        if self.codec == VideoCodec::H264 {
            self.separate_planes = separate_planes(unit).unwrap_or(self.separate_planes);
            if may_come_in_any_order(unit) && self.pictures.is_none() {
                self.pictures = Some(Box::new(Pictures::new()));
            }
            let begins_picture = self.pictures.as_mut().and_then(|pictures| pictures.begins_with(unit));
            if let UnitRole::Slice { starts_picture, .. } = &mut role {
                *starts_picture = begins_picture.unwrap_or(*starts_picture);
                *starts_picture &= !self.separate_planes || colour_plane(unit) == 0;
            }
        }
        let is_second_field = self.fields == 1 && matches!(unit, [0, ..]);
        let begins = self.current.has_picture
            && !is_second_field
            && matches!(
                role,
                UnitRole::Leading { .. }
                    | UnitRole::Slice {
                        starts_picture: true,
                        ..
                    }
            );
        let finished = begins.then(|| self.finish());
        match role {
            UnitRole::Slice { is_key, .. } => {
                self.current.has_picture = true;
                self.current.is_key |= is_key;
            }
            UnitRole::Leading { has_settings } => {
                self.current.has_settings |= has_settings;
                self.current.is_key |= self.codec == VideoCodec::Vc1 && !has_settings;
            }
            UnitRole::Other => self.fields += u32::from(self.is_mpeg2() && is_field(unit)),
        }
        finished
    }

    pub(super) fn finish(&mut self) -> AccessUnit {
        self.fields = 0;
        std::mem::take(&mut self.current)
    }

    const fn is_mpeg2(&self) -> bool {
        matches!(self.codec, VideoCodec::Mpeg1 | VideoCodec::Mpeg2)
    }
}
