//! Container detection from the first bytes; the file extension is never consulted.

use std::{borrow::Cow, fmt, path::Path, str::FromStr};

use crate::{
    UnknownName,
    decoders::common::{dv::is_frame as is_dv_frame, names::is_same_name},
    media::VideoCodec,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ContainerFormat {
    /// ISO-BMFF and `QuickTime`: MP4, MOV, M4V, 3GP.
    Mp4,
    Matroska,
    Avi,
    MpegTs,
    MpegPs,
    Flv,
    Ogg,
    Ivf,
    /// WMV and WMA.
    Asf,
    /// Files of studios and professional cameras.
    Mxf,
    /// Frames of VC-1 in the form of annex L of its standard.
    Rcv,
    /// Open bitstream units of AV1 with nothing around them, or with the lengths of annex B of its specification.
    Obu,
    /// Frames of DV with their sound inside, one behind the other.
    Dv,
    /// Coded video with start codes and nothing around it, such as ITU-T H.264 Annex B.
    Elementary(VideoCodec),
}

impl ContainerFormat {
    /// Those that hold any codec; [`ContainerFormat::Elementary`] exists for some of them.
    pub const ALL: [Self; 13] = [
        Self::Mp4,
        Self::Matroska,
        Self::Avi,
        Self::MpegTs,
        Self::MpegPs,
        Self::Flv,
        Self::Ogg,
        Self::Ivf,
        Self::Asf,
        Self::Mxf,
        Self::Rcv,
        Self::Obu,
        Self::Dv,
    ];

    /// The readable name, the short one, which is the first or only one that `ffprobe` prints or is told, and others in
    /// use, extensions of files among them.
    const fn names(self) -> Option<(&'static str, &'static str, &'static [&'static str])> {
        Some(match self {
            Self::Mp4 => ("MP4", "mp4", &["m4v", "mov", "3gp", "3g2", "QuickTime"]),
            Self::Matroska => ("Matroska", "matroska", &["mkv", "webm", "mk3d"]),
            Self::Avi => ("AVI", "avi", &["divx"]),
            Self::MpegTs => ("MPEG-TS", "mpegts", &["ts", "m2ts", "mts"]),
            Self::MpegPs => ("MPEG-PS", "mpegps", &["mpg", "mpeg", "vob"]),
            Self::Flv => ("Flash Video", "flv", &[]),
            Self::Ogg => ("Ogg", "ogg", &["ogv", "ogm"]),
            Self::Ivf => ("IVF", "ivf", &[]),
            Self::Asf => ("ASF", "asf", &["wmv"]),
            Self::Mxf => ("MXF", "mxf", &[]),
            Self::Rcv => ("RCV", "rcv", &[]),
            Self::Obu => ("AV1 stream", "obu", &[]),
            Self::Dv => ("DV stream", "dv", &["dif"]),
            Self::Elementary(_) => return None,
        })
    }

    /// The name that `ffprobe` prints, or the one of several that says most.
    pub fn short_name(self) -> Cow<'static, str> {
        match (self.names(), self) {
            (Some((_, short, _)), _) => Cow::Borrowed(short),
            (None, Self::Elementary(codec)) => codec.short_name(),
            (None, _) => Cow::Borrowed(""),
        }
    }

    /// What the extension of a file promises. Reading never asks for it, writing has nothing else to go by.
    pub fn of_path(path: &Path) -> Option<Self> {
        path.extension()?.to_str()?.parse().ok()
    }
}

/// The name to show to people.
impl fmt::Display for ContainerFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.names(), self) {
            (None, Self::Elementary(codec)) => write!(f, "{codec} stream"),
            (names, _) => f.pad(names.map_or("", |(readable, ..)| readable)),
        }
    }
}

/// Takes the names of `Display` and [`ContainerFormat::short_name`] and the usual extensions, in any case.
impl FromStr for ContainerFormat {
    type Err = UnknownName;

    fn from_str(name: &str) -> Result<Self, UnknownName> {
        let is_called = |format: &Self| {
            format.names().is_some_and(|(readable, short, others)| {
                let mut names = [readable, short].into_iter().chain(others.iter().copied());
                names.any(|known| is_same_name(known, name))
            })
        };
        Self::ALL.into_iter().find(is_called).ok_or_else(|| UnknownName {
            what: "container",
            name: name.to_owned(),
        })
    }
}

const EBML_MAGIC: &[u8] = &[0x1A, 0x45, 0xDF, 0xA3];
const ASF_MAGIC: &[u8] = &[0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11];
/// How the labels of all packs of defined length begin.
const MXF_SETS: &[u8] = &[0x06, 0x0E, 0x2B, 0x34, 2, 5, 1];
pub(crate) const PACK_START_CODE: &[u8] = &[0, 0, 1, 0xBA];
const START_CODE: &[u8] = &[0, 0, 1];
const PACK_MPEG1: usize = 12;
const PACK_MPEG2: usize = 14;
/// How far into a file the first packet of a recording is looked for, which may begin anywhere.
const MAX_LOST_START: usize = 1 << 17;
pub(crate) const TS_SYNC: u8 = 0x47;
pub(crate) const TS_PACKET: usize = 188;
const TS_SYNCS_REQUIRED: usize = 3;
/// More of them when the file does not begin with a packet.
const TS_SYNCS_REQUIRED_INSIDE: usize = 8;
/// Distance of packets with a time code of 4 bytes in front, as Blu-ray discs and camcorders write them, and of those
/// with 16 bytes for the correction of errors.
const TS_STRIDES: [usize; 3] = [TS_PACKET, TIMED_TS_PACKET, 204];
pub(crate) const TIMED_TS_PACKET: usize = 192;
/// The two matrices of an MPEG sequence header and some stuffing.
const MAX_MPEG_MATRICES: usize = 256;
/// Boxes that may open an ISO-BMFF or `QuickTime` file.
const LEADING_BOXES: [&[u8; 4]; 8] = [b"ftyp", b"styp", b"moov", b"mdat", b"moof", b"free", b"skip", b"wide"];

impl ContainerFormat {
    pub fn detect(data: &[u8]) -> Option<Self> {
        let at = |offset: usize, magic: &[u8]| data.get(offset..offset + magic.len()) == Some(magic);
        if data
            .get(4..8)
            .is_some_and(|kind| LEADING_BOXES.iter().any(|known| *known == kind))
        {
            Some(Self::Mp4)
        } else if at(0, EBML_MAGIC) || is_damaged_ebml(data) {
            Some(Self::Matroska)
        } else if at(0, b"RIFF") && (at(8, b"AVI ") || at(8, b"AVIX")) {
            Some(Self::Avi)
        } else if at(0, PACK_START_CODE) {
            Some(Self::MpegPs)
        } else if at(0, b"FLV\x01") {
            Some(Self::Flv)
        } else if at(0, b"OggS") {
            Some(Self::Ogg)
        } else if at(0, b"DKIF") {
            Some(Self::Ivf)
        } else if at(0, ASF_MAGIC) {
            Some(Self::Asf)
        } else if is_mxf_header(data) {
            Some(Self::Mxf)
        } else if matches!(data, [_, _, _, 0xC5, 4 | 5, 0, 0, 0, ..]) {
            Some(Self::Rcv)
        } else if is_dv_frame(data) {
            Some(Self::Dv)
        } else if starts_with_obus(data) || starts_with_sized_obus(data) {
            Some(Self::Obu)
        } else if transport_stream_layout(data).is_some_and(|(start, stride)| is_transport_stream(data, start, stride))
        {
            // what is left of a packet at the start may look like coded video
            Some(Self::MpegTs)
        } else if program_stream_start(data).is_some() {
            Some(Self::MpegPs)
        } else if let Some(codec) = codec_of_stream(data) {
            Some(Self::Elementary(codec))
        } else {
            let transport_stream = transport_stream_layout(data).map(|_| Self::MpegTs);
            transport_stream
                .or_else(|| mxf_start(data).map(|_| Self::Mxf))
                .or_else(|| dv_start(data).map(|_| Self::Dv))
        }
    }
}

/// Whether a wrong byte in the name of the first element is all that hides a Matroska file.
fn is_damaged_ebml(data: &[u8]) -> bool {
    /// The type of the file stands in the first element, which is short.
    const REACH: usize = 64;
    let Some((magic, rest)) = data.split_first_chunk::<4>() else {
        return false;
    };
    let right = magic.iter().zip(EBML_MAGIC).filter(|(a, b)| a == b).count();
    let start = rest.get(..REACH).unwrap_or(rest);
    let has = |name: &[u8]| memchr::memmem::find(start, name).is_some();
    right + 1 == EBML_MAGIC.len() && (has(b"\x42\x82\x88matroska") || has(b"\x42\x82\x84webm"))
}

/// Place of the first frame of DV near the beginning of a file.
pub(crate) fn dv_start(data: &[u8]) -> Option<usize> {
    /// Bytes of a frame: twelve thousand for each of its parts, which are ten or twelve in up to four channels.
    const SIZES: [usize; 6] = [120_000, 144_000, 240_000, 288_000, 480_000, LARGEST];
    const LARGEST: usize = 576_000;
    /// The bits that are reserved are ones, and the others number the channel, which looks like a frame of its own.
    const FIRST_BLOCK: &[u8] = &[0x1F, 7, 0];
    if is_dv_frame(data) {
        return Some(0);
    }
    let searched = data.get(..LARGEST.min(data.len()))?;
    let begins = |place: &[u8]| place.starts_with(FIRST_BLOCK) && is_dv_frame(place);
    let is_followed = |frame: &[u8]| {
        let mut next = SIZES.iter().map(|&size| frame.get(size..));
        next.any(|next| next.is_none_or(begins))
    };
    memchr::memmem::find_iter(searched, FIRST_BLOCK).find(|&place| {
        let frame = data.get(place..).unwrap_or_default();
        begins(frame) && is_followed(frame)
    })
}

/// Whether the pack of the first partition of an MXF file begins here, SMPTE ST 377-1 table 6.
fn is_mxf_header(data: &[u8]) -> bool {
    // between both parts is the version of the registry
    let registry = data.starts_with(MXF_SETS);
    registry
        && data
            .get(MXF_SETS.len() + 1..)
            .is_some_and(|rest| rest.starts_with(&[0x0D, 1, 2, 1, 1, 2]))
}

/// Place of the first partition of an MXF file, in front of which may be something else, SMPTE ST 377-1 section 6.6.
pub(crate) fn mxf_start(data: &[u8]) -> Option<usize> {
    const LONGEST_RUN_IN: usize = 1 << 16;
    let searched = data.get(..data.len().min(LONGEST_RUN_IN + MXF_SETS.len()))?;
    let mut places = memchr::memmem::find_iter(searched, MXF_SETS);
    places.find(|&place| data.get(place..).is_some_and(is_mxf_header))
}

/// Size of the header of a pack of a program stream (MPEG-2) or system stream (MPEG-1), at the start of `data`.
pub(crate) fn pack_size(data: &[u8]) -> Option<usize> {
    match data.get(4)? >> 4 {
        0b0100..=0b0111 => Some(PACK_MPEG2 + usize::from(data.get(PACK_MPEG2 - 1)? & 7)),
        0b0010 => Some(PACK_MPEG1),
        _ => None,
    }
}

/// Size of the unit of a program stream at the start of `data`, the header of a pack or a packet.
pub(crate) fn program_unit_size(data: &[u8]) -> Option<usize> {
    const LENGTH_END: usize = 6;
    match data {
        [0, 0, 1, 0xBA, ..] => pack_size(data),
        [0, 0, 1, 0xBB..=0xEF, high, low, ..] => Some(LENGTH_END + usize::from(u16::from_be_bytes([*high, *low]))),
        _ => None,
    }
}

/// Position of the first unit of a program stream. Behind one that is not a pack at the start of the file more units
/// have to follow, some of them packs.
pub(crate) fn program_stream_start(data: &[u8]) -> Option<usize> {
    const UNITS_REQUIRED: usize = 4;
    /// Packets that nothing but a program stream has one behind the other. Some have a pack only every few hundred.
    const MAX_UNITS: usize = 64;
    let is_followed = |start: usize| {
        let (mut position, mut has_pack) = (start, false);
        for count in 0..MAX_UNITS {
            if has_pack && count >= UNITS_REQUIRED {
                return true;
            }
            let rest = data.get(position..).unwrap_or_default();
            let Some(size) = program_unit_size(rest) else {
                return false;
            };
            has_pack |= rest.starts_with(PACK_START_CODE);
            position += size;
        }
        true
    };
    if data.starts_with(PACK_START_CODE) {
        return Some(0);
    }
    let searched = data.get(..MAX_LOST_START.min(data.len()))?;
    memchr::memmem::find_iter(searched, START_CODE).find(|&start| is_followed(start))
}

/// A delimiter of temporal units and a sequence header, both with their sizes.
pub(crate) const fn starts_with_obus(data: &[u8]) -> bool {
    matches!(data, [0x12, 0, 0x0A | 0x0E, ..])
}

/// The same with the sizes of the temporal unit, of the frame unit and of each of the two in front, as annex B of the
/// specification of AV1 has it.
fn starts_with_sized_obus(data: &[u8]) -> bool {
    const MAX_SIZE_BYTES: usize = 4;
    let behind_size = |data: &'_ [u8]| data.iter().take(MAX_SIZE_BYTES).position(|byte| byte & 0x80 == 0);
    let Some(rest) = behind_size(data).and_then(|at| data.get(at + 1..)) else {
        return false;
    };
    let Some(rest) = behind_size(rest).and_then(|at| rest.get(at + 1..)) else {
        return false;
    };
    // the size of a sequence header fits into a single byte
    matches!(
        rest,
        [1, 0x10, 5..=0x7F, 0x08 | 0x0C, ..] | [2, 0x12, 0, 5..=0x7F, 0x0A | 0x0E, ..]
    )
}

fn has_syncs(data: &[u8], (start, stride): (usize, usize), count: usize) -> bool {
    (0..count).all(|index| data.get(start + index * stride) == Some(&TS_SYNC))
}

/// Whether there are too many packets for a coincidence.
fn is_transport_stream(data: &[u8], start: usize, stride: usize) -> bool {
    has_syncs(data, (start, stride), TS_SYNCS_REQUIRED_INSIDE)
}

/// Position of the first packet of a transport stream and the distance to the next one.
pub(crate) fn transport_stream_layout(data: &[u8]) -> Option<(usize, usize)> {
    let regular = [(0, TS_PACKET), (TIMED_TS_PACKET - TS_PACKET, TIMED_TS_PACKET)];
    let regular = regular
        .into_iter()
        .find(|&layout| has_syncs(data, layout, TS_SYNCS_REQUIRED));
    let regular = regular.or_else(|| {
        TS_STRIDES.into_iter().find_map(|stride| {
            let start = (0..stride).find(|&start| is_transport_stream(data, start, stride))?;
            Some((start, stride))
        })
    });
    regular.or_else(|| {
        (0..MAX_LOST_START.min(data.len())).find_map(|start| {
            let stride = TS_STRIDES
                .into_iter()
                .find(|&stride| is_transport_stream(data, start, stride))?;
            Some((start, stride))
        })
    })
}

/// Codec of a stream that begins with a start code and a unit that may come first: a parameter set, an access unit
/// delimiter or supplemental information.
pub(crate) fn codec_of_stream(data: &[u8]) -> Option<VideoCodec> {
    const H264_SPS: u8 = 7;
    const H264_WITHOUT_REFERENCE: [u8; 2] = [0x06, 0x09];
    /// First header bytes of the parameter sets, the delimiter and supplemental information.
    const MPEG_SEQUENCE: u8 = 0xB3;
    const MPEG_EXTENSION: u8 = 0xB5;
    /// Bytes of the header that cannot hold a start code, the matrices left out.
    const MPEG_SEQUENCE_HEADER: usize = 9;
    const HEVC_LEADING: [u8; 5] = [0x40, 0x42, 0x44, 0x46, 0x4E];
    let zeros = data.iter().take_while(|&&byte| byte == 0).count();
    let unit = data.get(zeros..)?;
    let [1, header, second, ..] = unit else {
        return None;
    };
    let is_h264 = header & 0x9F == H264_SPS && *header != H264_SPS || H264_WITHOUT_REFERENCE.contains(header);
    match header {
        _ if zeros < 2 => None,
        // a sequence set is followed by a picture set, whose code is the next one
        header if H264_WITHOUT_REFERENCE.contains(header) && is_row_of_slices(unit) => None,
        _ if is_h264 => Some(VideoCodec::H264),
        header if HEVC_LEADING.contains(header) && *second == 1 => {
            (!is_row_of_slices(unit)).then_some(VideoCodec::Hevc)
        }
        &MPEG_SEQUENCE => {
            let next = next_start_code(unit.get(MPEG_SEQUENCE_HEADER..)?);
            Some(if next == Some(MPEG_EXTENSION) {
                VideoCodec::Mpeg2
            } else {
                VideoCodec::Mpeg1
            })
        }
        // the advanced profile follows
        0x0F if second >> 6 == 3 => Some(VideoCodec::Vc1),
        0xB0 | 0x20..=0x2F => Some(VideoCodec::Mpeg4Part2),
        0..=0x1F if matches!(unit, [1, _, 0, 0, 1, 0x20..=0x2F, ..]) => Some(VideoCodec::Mpeg4Part2),
        _ => None,
    }
}

/// In the middle of an MPEG-2 picture the codes behind the start codes are numbers of rows, which go up one by one.
fn is_row_of_slices(unit: &[u8]) -> bool {
    let Some(&row) = unit.get(1) else { return false };
    let codes = unit.windows(4).filter_map(|window| match window {
        [0, 0, 1, code] => Some(*code),
        _ => None,
    });
    codes.into_iter().find(|&code| code != row) == row.checked_add(1)
}

/// Byte behind the next start code.
fn next_start_code(data: &[u8]) -> Option<u8> {
    data.windows(4).take(MAX_MPEG_MATRICES).find_map(|window| match window {
        [0, 0, 1, code] => Some(*code),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_name_leads_back_to_its_container() {
        for format in ContainerFormat::ALL {
            let (readable, short, others) = format.names().unwrap();
            for name in [readable, short].iter().chain(others) {
                assert_eq!(name.parse(), Ok(format), "{name}");
            }
        }
        assert_eq!(
            ContainerFormat::of_path(Path::new("a/b.MKV")),
            Some(ContainerFormat::Matroska)
        );
        assert_eq!(ContainerFormat::of_path(Path::new("mkv")), None);
        let bare = ContainerFormat::Elementary(VideoCodec::Mpeg2);
        assert_eq!(
            (bare.to_string(), &*bare.short_name()),
            ("MPEG-2 stream".to_owned(), "mpeg2video")
        );
    }

    #[test]
    fn recognizes_containers_by_content() {
        assert_eq!(
            ContainerFormat::detect(b"\0\0\0\x18ftypisom"),
            Some(ContainerFormat::Mp4)
        );
        assert_eq!(
            ContainerFormat::detect(b"RIFF\0\0\0\0AVI LIST"),
            Some(ContainerFormat::Avi)
        );
        assert_eq!(ContainerFormat::detect(b"RIFF\0\0\0\0WAVEfmt "), None);
        assert_eq!(
            ContainerFormat::detect(&[0x1A, 0x45, 0xDF, 0xA3, 0x9F]),
            Some(ContainerFormat::Matroska)
        );
        assert_eq!(
            ContainerFormat::detect(&[0, 0, 0, 1, 0x67, 0x42]),
            Some(ContainerFormat::Elementary(VideoCodec::H264))
        );
        assert_eq!(ContainerFormat::detect(&[0, 0, 1, 0xBC, 0x16]), None);
        let sequence = [
            0, 0, 1, 0xB3, 0x16, 0x01, 0x20, 0x13, 0xFF, 0xFF, 0xE0, 0x18, 0, 0, 1, 0xB5, 0x14,
        ];
        assert_eq!(
            ContainerFormat::detect(&sequence),
            Some(ContainerFormat::Elementary(VideoCodec::Mpeg2))
        );
        // the rows 6 and 7 of an MPEG-2 picture
        assert_eq!(
            ContainerFormat::detect(&[0, 0, 1, 6, 0x12, 0x34, 0, 0, 1, 7, 0x12]),
            None
        );
        // an icon
        assert_eq!(ContainerFormat::detect(&[0, 0, 1, 0, 1, 0, 16, 16, 0, 0, 1, 0]), None);
        assert_eq!(
            ContainerFormat::detect(&[0, 0, 0, 1, 0x40, 0x01]),
            Some(ContainerFormat::Elementary(VideoCodec::Hevc))
        );
        assert_eq!(ContainerFormat::detect(&[]), None);
    }

    #[test]
    fn mxf_may_begin_with_something_else() {
        let header = [6, 14, 43, 52, 2, 5, 1, 1, 13, 1, 2, 1, 1, 2, 4, 0, 0x83, 0, 0, 0];
        assert_eq!(ContainerFormat::detect(&header), Some(ContainerFormat::Mxf));
        let mut data = b"camouflage".to_vec();
        data.extend(header);
        assert_eq!(ContainerFormat::detect(&data), Some(ContainerFormat::Mxf));
        assert_eq!(mxf_start(&data), Some(10));
        let footer = [6, 14, 43, 52, 2, 5, 1, 1, 13, 1, 2, 1, 1, 4, 4, 0];
        assert_eq!(ContainerFormat::detect(&footer), None);
    }

    #[test]
    fn a_program_stream_may_begin_inside_a_pack() {
        let unit = [0, 0, 1, 0xE0, 0, 2, 0xFF, 0xFF];
        let mut data = vec![7; 1000];
        data.extend(PACK_START_CODE);
        data.extend([0x44, 0, 4, 0, 4, 1, 0, 0, 3, 0xF8]);
        assert_eq!(ContainerFormat::detect(&data), None);
        data.extend(unit.repeat(3));
        assert_eq!(program_stream_start(&data), Some(1000));
        assert_eq!(ContainerFormat::detect(&data), Some(ContainerFormat::MpegPs));
    }

    #[test]
    fn transport_stream_needs_repeated_sync_bytes() {
        let mut data = vec![0; TS_PACKET * TS_SYNCS_REQUIRED];
        data[0] = TS_SYNC;
        assert_eq!(ContainerFormat::detect(&data), None);
        data[TS_PACKET] = TS_SYNC;
        data[TS_PACKET * 2] = TS_SYNC;
        assert_eq!(ContainerFormat::detect(&data), Some(ContainerFormat::MpegTs));
    }
}
