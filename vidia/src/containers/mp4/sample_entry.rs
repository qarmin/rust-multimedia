//! Sample descriptions (`stsd`): which codec a track uses and its configuration record.

use super::{
    boxes::{Boxes, FourCc, Mp4Box},
    light,
    tables::SoundPacking,
};
use crate::{
    containers::fourcc,
    error::Result,
    media::{AudioCodec, ColorInfo, HdrInfo, PixelAspect, Scanning, TrackKind, UNKNOWN_COLOR, VideoCodec, VideoTrack},
    reader::ByteReader,
};

/// `reserved` and `data_reference_index`, shared by every sample entry.
const ENTRY_HEADER: usize = 8;
const VISUAL_BEFORE_SIZE: usize = 16;
const VISUAL_AFTER_SIZE: usize = 50;
const SOUND_VERSION_1: u16 = 1;
const SOUND_VERSION_2: u16 = 2;
/// What follows the fields that are read, before the boxes.
const SOUND_VERSION_1_REST: usize = 4;
const SOUND_VERSION_2_REST: usize = 12;
const MAX_ENTRIES: u32 = 1024;
pub(super) const HANDLER_VIDEO: FourCc = *b"vide";
pub(super) const HANDLER_SOUND: FourCc = *b"soun";

pub(super) const PIXEL_ASPECT: FourCc = *b"pasp";
/// How many fields a picture has, and their order.
pub(super) const FIELDS: FourCc = *b"fiel";
pub(super) const COLOR: FourCc = *b"colr";
/// Kind of a `colr` box that tells the numbers of ITU-T H.273, and the older one of `QuickTime` without the range.
pub(super) const COLOR_BY_CODES: FourCc = *b"nclx";
const COLOR_BY_CODES_QUICKTIME: FourCc = *b"nclc";
pub(super) const FULL_RANGE: u8 = 0x80;
const ENCRYPTED_VIDEO: FourCc = *b"encv";
const ENCRYPTED_SOUND: FourCc = *b"enca";
const PROTECTION: FourCc = *b"sinf";
const ORIGINAL_FORMAT: FourCc = *b"frma";
const ESDS: FourCc = *b"esds";
const ES_DESCRIPTOR: u8 = 3;
const DECODER_CONFIG_DESCRIPTOR: u8 = 4;
const DECODER_SPECIFIC_INFO: u8 = 5;
const ES_FLAG_DEPENDS_ON: u8 = 0x80;
const ES_FLAG_URL: u8 = 0x40;
const ES_FLAG_OCR: u8 = 0x20;
/// Between the object type and the nested descriptors: stream type, buffer size and two bit rates.
const DECODER_CONFIG_REST: usize = 12;

/// Children of a visual entry that hold what the decoder needs before the first sample.
const CONFIG_BOXES: [FourCc; 5] = [*b"avcC", *b"hvcC", *b"av1C", *b"vpcC", *b"glbl"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Handler {
    Video,
    Sound,
    Other,
}

impl Handler {
    pub(super) fn parse(hdlr: &Mp4Box<'_>) -> Result<Self> {
        let mut reader = ByteReader::new(hdlr.payload, hdlr.payload_offset, "hdlr box");
        reader.skip(8)?;
        Ok(match reader.array()? {
            HANDLER_VIDEO => Self::Video,
            HANDLER_SOUND => Self::Sound,
            _ => Self::Other,
        })
    }
}

/// `None` for profiles of ICC and for a box that is cut off.
fn parse_color(colr: &Mp4Box<'_>) -> Option<ColorInfo> {
    let mut reader = ByteReader::new(colr.payload, colr.payload_offset, "colr box");
    let kind: FourCc = reader.array().ok()?;
    if kind != COLOR_BY_CODES && kind != COLOR_BY_CODES_QUICKTIME {
        return None;
    }
    let mut code = || Some(u8::try_from(reader.u16_be().ok()?).unwrap_or(UNKNOWN_COLOR));
    let codes = [code()?, code()?, code()?];
    let is_full_range = kind == COLOR_BY_CODES && reader.u8().is_ok_and(|flags| flags & FULL_RANGE != 0);
    Some(ColorInfo::from_h273(is_full_range, codes))
}

/// Whether the box says what [`ColorInfo`] does, and nothing else.
#[cfg(feature = "rewrite")]
pub(super) fn has_color_codes(entry: &Mp4Box<'_>) -> bool {
    entry.kind == COLOR && parse_color(entry).is_some()
}

#[derive(Debug, Clone)]
pub(super) struct SampleEntry {
    pub(super) kind: TrackKind,
    pub(super) codec_config: Vec<u8>,
    pub(super) packing: Option<SoundPacking>,
    /// Sound whose samples are coded frames, not single values.
    pub(super) has_frames: bool,
}

/// Codecs of sound with a table entry for every frame, even when all of them have the same size.
const FRAMED_SOUND: [FourCc; 10] = [
    *b"mp4a", *b"alac", *b"Opus", *b"fLaC", *b"ac-3", *b"ec-3", *b"dtsc", *b"dtsh", *b"dtsl", *b"dtse",
];

/// Compressed sound of early MOV files, whose descriptions tell the size of the samples after decoding only.
fn packing_of_old_codec(kind: FourCc, channels: u32) -> Option<SoundPacking> {
    let (samples_per_packet, bytes_per_packet) = match &kind {
        b"ima4" => (64, 34 * channels),
        b"MAC3" => (6, 2 * channels),
        b"MAC6" => (6, channels),
        b"ulaw" | b"alaw" => (1, channels),
        b"Qclp" => (160, 35),
        b"agsm" => (160, 33),
        _ => return None,
    };
    Some(SoundPacking {
        samples_per_packet,
        bytes_per_packet,
    })
}

/// What the first description of a video has in it.
#[cfg(feature = "rewrite")]
pub(super) fn boxes_of_video<'a>(stsd: &Mp4Box<'a>) -> Vec<Mp4Box<'a>> {
    const BEFORE_ENTRIES: usize = 8;
    const SIZE: usize = 4;
    let entries = stsd.payload.get(BEFORE_ENTRIES..).unwrap_or_default();
    let entry = Boxes::new(entries, 0).next().and_then(Result::ok);
    let children = entry.and_then(|entry| {
        entry
            .payload
            .get(ENTRY_HEADER + VISUAL_BEFORE_SIZE + SIZE + VISUAL_AFTER_SIZE..)
    });
    Boxes::new(children.unwrap_or_default(), 0)
        .map_while(Result::ok)
        .collect()
}

/// The first description of a track of sound, for other containers.
#[cfg(feature = "convert")]
pub(super) struct SoundBoxes<'a> {
    pub(super) name: FourCc,
    /// Of a sample of one channel.
    pub(super) bits: u16,
    /// How uncompressed sound is laid out, in descriptions of version 2.
    pub(super) flags: Option<u32>,
    children: &'a [u8],
}

#[cfg(feature = "rewrite")]
pub(super) fn first_entry<'a>(stsd: &Mp4Box<'a>) -> Option<Mp4Box<'a>> {
    const BEFORE_ENTRIES: usize = 8;
    Boxes::new(stsd.payload.get(BEFORE_ENTRIES..)?, 0).next()?.ok()
}

#[cfg(feature = "convert")]
pub(super) fn sound_boxes<'a>(stsd: &Mp4Box<'a>) -> Option<SoundBoxes<'a>> {
    const VERSION_1_BYTES: usize = 16;
    /// From the size of the structure to the number of channels, and one field that is always the same.
    const VERSION_2_BEFORE_BITS: usize = 20;
    const VERSION_2_LAST: usize = 8;
    let entry = first_entry(stsd)?;
    let mut reader = ByteReader::new(entry.payload, 0, "sound sample entry");
    reader.skip(ENTRY_HEADER).ok()?;
    let version = reader.u16_be().ok()?;
    // vendor and channels
    reader.skip(6 + 2).ok()?;
    let mut bits = reader.u16_be().ok()?;
    // compression and the rate
    reader.skip(4 + 4).ok()?;
    let mut flags = None;
    match version {
        SOUND_VERSION_1 => reader.skip(VERSION_1_BYTES).ok()?,
        SOUND_VERSION_2 => {
            reader.skip(VERSION_2_BEFORE_BITS).ok()?;
            bits = u16::try_from(reader.u32_be().ok()?).ok()?;
            flags = Some(reader.u32_be().ok()?);
            reader.skip(VERSION_2_LAST).ok()?;
        }
        _ => {}
    }
    Some(SoundBoxes {
        name: entry.kind,
        bits,
        flags,
        children: reader.rest(),
    })
}

#[cfg(feature = "convert")]
impl<'a> SoundBoxes<'a> {
    /// `QuickTime` puts another box around those of the codec.
    pub(super) fn find(&self, kind: FourCc) -> Option<Mp4Box<'a>> {
        find_sound_box(self.children, kind)
    }

    /// Kind and settings of an elementary stream.
    pub(super) fn stream(&self) -> Option<(u8, Vec<u8>)> {
        let stream = ElementaryStream::parse(&self.find(ESDS)?).ok()?;
        Some((stream.object_type, stream.specific_info))
    }
}

/// Bytes of a sample of all channels when the first description says that they are not coded.
#[cfg(feature = "rewrite")]
pub(super) fn packing_of_pcm(stsd: &Mp4Box<'_>, channels: u16) -> Option<SoundPacking> {
    const BEFORE_BOXES: usize = 28;
    const BITS_AT: usize = 5;
    let entry = first_entry(stsd)?;
    if !matches!(&entry.kind, b"ipcm" | b"fpcm") {
        return None;
    }
    let settings = find_sound_box(entry.payload.get(BEFORE_BOXES..)?, *b"pcmC")?;
    let bits = u32::from(*settings.payload.get(BITS_AT)?);
    Some(SoundPacking {
        samples_per_packet: 1,
        bytes_per_packet: bits.div_ceil(8) * u32::from(channels),
    })
    .filter(|packing| packing.bytes_per_packet > 0)
}

impl SampleEntry {
    const OTHER: Self = Self {
        kind: TrackKind::Other,
        codec_config: Vec::new(),
        packing: None,
        has_frames: false,
    };

    /// Reads the descriptions up to the first unreadable one, which is an error only when nothing precedes it.
    pub(super) fn parse_all(stsd: &Mp4Box<'_>, handler: Handler) -> Result<Vec<Self>> {
        let mut reader = ByteReader::new(stsd.payload, stsd.payload_offset, "stsd box");
        reader.skip(4)?;
        let entry_count = reader.u32_be()?;
        let offset = reader.offset();
        let mut entries = Vec::new();
        for entry in Boxes::new(reader.rest(), offset).take(entry_count.min(MAX_ENTRIES) as usize) {
            match entry.and_then(|entry| Self::parse(&entry, handler)) {
                Ok(entry) => entries.push(entry),
                Err(error) if entries.is_empty() => return Err(error),
                Err(_) => break,
            }
        }
        if entries.is_empty() {
            return Err(reader.malformed());
        }
        Ok(entries)
    }

    fn parse(entry: &Mp4Box<'_>, handler: Handler) -> Result<Self> {
        match handler {
            Handler::Video => Self::parse_video(entry),
            Handler::Sound => Self::parse_sound(entry),
            Handler::Other => Ok(Self::OTHER),
        }
    }

    fn parse_video(entry: &Mp4Box<'_>) -> Result<Self> {
        let mut reader = ByteReader::new(entry.payload, entry.payload_offset, "video sample entry");
        reader.skip(ENTRY_HEADER + VISUAL_BEFORE_SIZE)?;
        let width = u32::from(reader.u16_be()?);
        let height = u32::from(reader.u16_be()?);
        reader.skip(VISUAL_AFTER_SIZE)?;
        let children_offset = reader.offset();
        let children = Boxes::new(reader.rest(), children_offset);
        let mut codec = codec_of_entry(entry.kind);
        let mut codec_config = Vec::new();
        let mut pixel_aspect = None;
        let mut color = ColorInfo::default();
        let mut hdr = HdrInfo::default();
        let mut scanning = None;
        for child in children.clone().flatten() {
            if CONFIG_BOXES.contains(&child.kind) {
                codec_config = child.payload.to_vec();
            } else if child.kind == PIXEL_ASPECT {
                let mut sides = ByteReader::new(child.payload, child.payload_offset, "pasp box");
                pixel_aspect = PixelAspect::new(sides.u32_be()?, sides.u32_be()?);
            } else if child.kind == FIELDS {
                scanning = match child.payload.first_chunk::<2>() {
                    Some([1, _]) => Some(Scanning::Progressive),
                    Some(&[2, order]) => Some(Scanning::of_fields(order)),
                    _ => None,
                };
            } else if child.kind == COLOR {
                color = parse_color(&child).unwrap_or(color);
            } else if child.kind == ESDS {
                let stream = ElementaryStream::parse(&child)?;
                codec = stream.codec.unwrap_or(codec);
                codec_config = stream.specific_info;
            } else {
                light::read(&child, &mut hdr);
            }
        }
        if entry.kind == ENCRYPTED_VIDEO {
            codec = VideoCodec::Encrypted(original_format(children).unwrap_or(ENCRYPTED_VIDEO));
        }
        Ok(Self {
            kind: TrackKind::Video(VideoTrack {
                codec,
                width,
                height,
                orientation: Default::default(),
                pixel_aspect,
                color,
                hdr,
                scanning,
            }),
            codec_config,
            packing: None,
            has_frames: false,
        })
    }

    fn parse_sound(entry: &Mp4Box<'_>) -> Result<Self> {
        let mut reader = ByteReader::new(entry.payload, entry.payload_offset, "sound sample entry");
        reader.skip(ENTRY_HEADER)?;
        let version = reader.u16_be()?;
        reader.skip(6)?;
        let mut channels = reader.u16_be()?;
        let bits = reader.u16_be()?;
        reader.skip(4)?;
        let mut sample_rate = reader.u32_be()? >> 16;
        let uncompressed = SoundPacking {
            samples_per_packet: 1,
            bytes_per_packet: u32::from(bits.div_ceil(8)) * u32::from(channels),
        };
        let mut packing = packing_of_old_codec(entry.kind, channels.into()).unwrap_or(uncompressed);
        let mut extension = 0;
        if version == SOUND_VERSION_1 {
            extension = SOUND_VERSION_1_REST;
            let samples_per_packet = reader.u32_be()?;
            reader.skip(4)?;
            let bytes_per_frame = reader.u32_be()?;
            if samples_per_packet > 0 && bytes_per_frame > 0 {
                packing = SoundPacking {
                    samples_per_packet,
                    bytes_per_packet: bytes_per_frame,
                };
            }
        } else if version == SOUND_VERSION_2 {
            extension = SOUND_VERSION_2_REST;
            reader.skip(4)?;
            sample_rate = f64::from_bits(reader.u64_be()?) as u32;
            channels = u16::try_from(reader.u32_be()?).unwrap_or(u16::MAX);
            reader.skip(4)?;
            let bits_per_channel = reader.u32_be()?;
            packing.bytes_per_packet = bits_per_channel.div_ceil(8).saturating_mul(u32::from(channels));
        }
        let children = reader.skip(extension).map(|()| reader.rest()).unwrap_or_default();
        let (codec, codec_config) = match &entry.kind {
            b"mp4a" => codec_of_stream(children),
            b"ac-3" | b"ec-3" => (AudioCodec::Ac3, Vec::new()),
            b"fLaC" => (AudioCodec::Flac, Vec::new()),
            // the tables of QuickTime count samples, so packets are whole chunks
            b".mp3" | b"ms\0\x55" => (AudioCodec::MpegStream, Vec::new()),
            b"Opus" => (AudioCodec::Opus, Vec::new()),
            b"dtsc" | b"dtsh" | b"dtsl" | b"dtse" => (AudioCodec::Dts, Vec::new()),
            _ => (AudioCodec::Other, Vec::new()),
        };
        let format = match entry.kind {
            ENCRYPTED_SOUND => original_format(Boxes::new(children, 0)).unwrap_or(ENCRYPTED_SOUND),
            format => format,
        };
        Ok(Self {
            kind: TrackKind::Audio {
                codec,
                sample_rate,
                channels,
            },
            codec_config,
            packing: Some(packing),
            has_frames: FRAMED_SOUND.contains(&format),
        })
    }
}

/// What the samples of an encrypted track are once they are decrypted, ISO/IEC 14496-12 section 8.12.
fn original_format(mut children: Boxes<'_>) -> Option<FourCc> {
    let protection = children.find_map(|child| child.ok().filter(|child| child.kind == PROTECTION))?;
    protection.child(ORIGINAL_FORMAT)?.payload.first_chunk().copied()
}

/// A box of the codec; `QuickTime` has one of its own around it.
fn find_sound_box(children: &[u8], kind: FourCc) -> Option<Mp4Box<'_>> {
    let find = |data, kind: FourCc| Boxes::new(data, 0).flatten().find(|child| child.kind == kind);
    find(children, kind).or_else(|| find(find(children, *b"wave")?.payload, kind))
}

/// The codec that a stream of MPEG-4 has inside, with the configuration of AAC.
fn codec_of_stream(children: &[u8]) -> (AudioCodec, Vec<u8>) {
    let description = find_sound_box(children, ESDS);
    let Some(stream) = description.and_then(|description| ElementaryStream::parse(&description).ok()) else {
        return (AudioCodec::Other, Vec::new());
    };
    match stream.object_type {
        AAC | AAC_MAIN_OF_MPEG_2..=AAC_SCALABLE_OF_MPEG_2 => (AudioCodec::Aac, stream.specific_info),
        MPEG_2_SOUND | MPEG_1_SOUND => (AudioCodec::Mpeg, Vec::new()),
        DTS..=DTS_LOSSLESS => (AudioCodec::Dts, Vec::new()),
        _ => (AudioCodec::Other, Vec::new()),
    }
}

pub(super) fn is_known_video(name: FourCc) -> bool {
    name == ENCRYPTED_VIDEO || !matches!(codec_of_entry(name), VideoCodec::Other(_))
}

pub(super) fn is_known_sound(name: FourCc) -> bool {
    /// Uncompressed sound, whose description has no box that would tell what it is.
    const PLAIN: [FourCc; 16] = [
        *b"sowt",
        *b"twos",
        *b"raw ",
        *b"lpcm",
        *b"in24",
        *b"in32",
        *b"fl32",
        *b"fl64",
        *b"ipcm",
        *b"fpcm",
        *b"NONE",
        *b"samr",
        *b"sawb",
        *b".mp3",
        *b"ms\0\x55",
        *b"ac-4",
    ];
    name == ENCRYPTED_SOUND
        || FRAMED_SOUND.contains(&name)
        || PLAIN.contains(&name)
        || packing_of_old_codec(name, 1).is_some()
}

fn codec_of_entry(kind: FourCc) -> VideoCodec {
    match &kind {
        b"avc1" | b"avc2" | b"avc3" | b"avc4" | b"dva1" | b"dvav" => VideoCodec::H264,
        b"hvc1" | b"hev1" | b"hvc2" | b"hev2" | b"dvh1" | b"dvhe" => VideoCodec::Hevc,
        b"av01" | b"dav1" => VideoCodec::Av1,
        b"vp08" => VideoCodec::Vp8,
        b"vp09" => VideoCodec::Vp9,
        b"mp4v" | b"XVID" | b"DIVX" | b"FMP4" => VideoCodec::Mpeg4Part2,
        b"s263" | b"h263" | b"H263" => VideoCodec::H263,
        b"FLV1" => VideoCodec::Sorenson,
        b"m2v1" | b"mpg2" => VideoCodec::Mpeg2,
        b"m1v1" | b"m1v " | b"mpg1" | b"mpeg" => VideoCodec::Mpeg1,
        b"jpeg" | b"mjpa" | b"mjpg" | b"MJPG" | b"AVDJ" => VideoCodec::Mjpeg,
        b"VP31" => VideoCodec::Vp3,
        b"apch" | b"apcn" | b"apcs" | b"apco" | b"ap4h" | b"ap4x" => VideoCodec::Prores,
        b"AVdn" | b"AVdh" => VideoCodec::Dnxhd,
        // the last ones are of high definition; `dvh1` is HEVC with Dolby Vision
        b"dvc " | b"dvcp" | b"dvpp" | b"dv5p" | b"dv5n" | b"AVdv" | b"AVd1" | b"dvhp" | b"dvhq" | b"dvh2" | b"dvh3"
        | b"dvh4" | b"dvh5" | b"dvh6" => VideoCodec::Dv,
        b"FFV1" => VideoCodec::Ffv1,
        // `QuickTime` files of other programs also have the names of AVI
        _ => fourcc::codec_of(kind),
    }
}

// Numbers of codecs in `objectTypeIndication`, ISO/IEC 14496-1 section 7.2.6.6 and its registration authority.
const AAC: u8 = 0x40;
const AAC_MAIN_OF_MPEG_2: u8 = 0x66;
const AAC_SCALABLE_OF_MPEG_2: u8 = 0x68;
const MPEG_2_SOUND: u8 = 0x69;
const MPEG_1_SOUND: u8 = 0x6B;
const DTS: u8 = 0xA9;
const DTS_LOSSLESS: u8 = 0xAC;

/// What the `esds` box says, ISO/IEC 14496-1 section 7.2.6.
struct ElementaryStream {
    object_type: u8,
    codec: Option<VideoCodec>,
    specific_info: Vec<u8>,
}

impl ElementaryStream {
    fn parse(esds: &Mp4Box<'_>) -> Result<Self> {
        let mut reader = ByteReader::new(esds.payload, esds.payload_offset, "esds box");
        reader.skip(4)?;
        let mut tag = descriptor(&mut reader)?;
        if tag == ES_DESCRIPTOR {
            reader.skip(2)?;
            let flags = reader.u8()?;
            if flags & ES_FLAG_DEPENDS_ON != 0 {
                reader.skip(2)?;
            }
            if flags & ES_FLAG_URL != 0 {
                let length = reader.u8()?;
                reader.skip(usize::from(length))?;
            }
            if flags & ES_FLAG_OCR != 0 {
                reader.skip(2)?;
            }
            tag = descriptor(&mut reader)?;
        }
        if tag != DECODER_CONFIG_DESCRIPTOR {
            return Err(reader.malformed());
        }
        let object_type = reader.u8()?;
        let codec = match object_type {
            0x20 => Some(VideoCodec::Mpeg4Part2),
            0x21 => Some(VideoCodec::H264),
            0x23 => Some(VideoCodec::Hevc),
            0x60..=0x65 => Some(VideoCodec::Mpeg2),
            0x6A => Some(VideoCodec::Mpeg1),
            0x6C => Some(VideoCodec::Mjpeg),
            _ => None,
        };
        reader.skip(DECODER_CONFIG_REST)?;
        let mut specific_info = Vec::new();
        if !reader.is_empty() {
            let (tag, length) = descriptor_header(&mut reader)?;
            if tag == DECODER_SPECIFIC_INFO {
                specific_info = reader.bytes(length.min(reader.remaining()))?.to_vec();
            }
        }
        Ok(Self {
            object_type,
            codec,
            specific_info,
        })
    }
}

fn descriptor(reader: &mut ByteReader<'_>) -> Result<u8> {
    descriptor_header(reader).map(|(tag, _)| tag)
}

/// Tag and length; the length is coded in up to four groups of seven bits.
fn descriptor_header(reader: &mut ByteReader<'_>) -> Result<(u8, usize)> {
    const MAX_LENGTH_BYTES: usize = 4;
    let tag = reader.u8()?;
    let mut length = 0;
    for _ in 0..MAX_LENGTH_BYTES {
        let byte = reader.u8()?;
        length = length << 7 | usize::from(byte & 0x7F);
        if byte & 0x80 == 0 {
            break;
        }
    }
    Ok((tag, length))
}

#[cfg(test)]
mod tests;
