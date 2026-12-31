//! Track descriptions and the parts of the segment that surround them.

use std::{borrow::Cow, time::Duration};

use miniz_oxide::inflate::{TINFLStatus, decompress_to_vec_zlib_with_limit};

use super::{
    element::{Element, id},
    light,
};
use crate::{
    containers::fourcc::{BitmapInfo, codec_of},
    error::{Error, Result},
    limits::Limits,
    media::{
        AudioCodec, ColorInfo, HdrInfo, Orientation, PixelAspect, Rotation, Scanning, TimeBase, Track, TrackKind,
        UNKNOWN_COLOR, VideoCodec, VideoTrack,
    },
};

pub(super) const TYPE_VIDEO: u64 = 1;
pub(super) const TYPE_AUDIO: u64 = 2;
/// Algorithms of `ContentCompression`.
const ZLIB: u64 = 0;
const HEADER_STRIPPING: u64 = 3;
/// `ContentEncodingScope`: every frame, and nothing else.
const ONLY_FRAMES: u64 = 1;
pub(super) const NANOSECONDS: u32 = 1_000_000_000;
const DEFAULT_TIMESTAMP_SCALE: u32 = 1_000_000;
/// Primaries, transfer and matrix by the numbers of ITU-T H.273.
pub(super) const COLOR_CODES: [u32; 3] = [id::PRIMARIES, id::TRANSFER_CHARACTERISTICS, id::MATRIX_COEFFICIENTS];
/// `Range` of a `Colour` element; the other one is 1.
pub(super) const FULL_RANGE: u64 = 2;
#[cfg(feature = "rewrite")]
pub(super) const LIMITED_RANGE: u64 = 1;
/// Starts of the names of subtitles that are text.
const TEXT_CODECS: [&[u8]; 4] = [b"S_TEXT", b"S_ASS", b"S_SSA", b"D_WEBVTT"];
const DEFAULT_SAMPLE_RATE: f64 = 8000.0;

/// What was done to every frame of a track before it was stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Packing<'a> {
    None,
    /// These bytes were cut from its start.
    Stripped(&'a [u8]),
    /// Compressed with zlib, which most files have for their subtitles.
    Deflated,
    /// Nothing that is undone here: the packets are as they are in the file, and a new file has to describe them so.
    Kept,
}

#[derive(Debug, Clone)]
pub(super) struct MkvTrack<'a> {
    pub(super) info: Track,
    pub(super) packing: Packing<'a>,
    /// Taken from the time stamps of sound that starts with priming samples, in ticks.
    pub(super) delay: i64,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct SegmentInfo {
    pub(super) base: TimeBase,
    pub(super) duration: Option<Duration>,
    /// Whether there is one at all, be it zero or without sense.
    pub(super) has_duration: bool,
}

impl Default for SegmentInfo {
    fn default() -> Self {
        Self {
            base: TimeBase::new(DEFAULT_TIMESTAMP_SCALE, NANOSECONDS),
            duration: None,
            has_duration: false,
        }
    }
}

impl SegmentInfo {
    pub(super) fn parse(data: &[u8], info: &Element) -> Self {
        let scale = info
            .child(data, id::TIMESTAMP_SCALE)
            .and_then(|scale| u32::try_from(scale.unsigned(data)?).ok())
            .filter(|&scale| scale > 0)
            .unwrap_or(DEFAULT_TIMESTAMP_SCALE);
        let element = info.child(data, id::DURATION);
        let duration = element
            .and_then(|duration| duration.float(data))
            .and_then(|ticks| Duration::try_from_secs_f64(ticks * f64::from(scale) / f64::from(NANOSECONDS)).ok());
        Self {
            base: TimeBase::new(scale, NANOSECONDS),
            duration: duration.filter(|duration| !duration.is_zero()),
            has_duration: element.is_some(),
        }
    }
}

impl<'a> MkvTrack<'a> {
    pub(super) fn parse(data: &'a [u8], entry: &Element, segment: SegmentInfo) -> Result<Self> {
        let missing = |what| Error::Malformed {
            what,
            offset: entry.offset as u64,
        };
        let number = |id| entry.child(data, id).and_then(|child| child.unsigned(data));
        let track_number = number(id::TRACK_NUMBER)
            .and_then(|number| u32::try_from(number).ok())
            .ok_or_else(|| missing("Matroska track without a number"))?;
        let codec_id = entry
            .child(data, id::CODEC_ID)
            .map(|codec| codec.string(data))
            .unwrap_or_default();
        let mut codec_config = entry
            .child(data, id::CODEC_PRIVATE)
            .map(|config| config.payload(data))
            .unwrap_or_default();
        let mut kind = match number(id::TRACK_TYPE) {
            Some(TYPE_VIDEO) => {
                let mut video = parse_video(data, entry);
                (video.codec, codec_config) = video_codec(codec_id, codec_config);
                TrackKind::Video(video)
            }
            Some(TYPE_AUDIO) => parse_audio(data, entry, codec_id),
            _ => TrackKind::Other,
        };
        let is_text = TEXT_CODECS.iter().any(|name| codec_id.starts_with(name));
        let packing = parse_encodings(data, entry, &kind, is_text)?;
        if let (Packing::Kept, TrackKind::Audio { codec, .. }) = (packing, &mut kind) {
            *codec = AudioCodec::Other;
        }
        let tick = i64::from(segment.base.numerator);
        let delay = number(id::CODEC_DELAY).and_then(|delay| i64::try_from(delay).ok());
        Ok(Self {
            packing,
            delay: delay.map_or(0, |delay| (delay + tick / 2) / tick),
            info: Track {
                id: track_number,
                kind,
                time_base: segment.base,
                duration: segment.duration,
                packet_count: None,
                byte_count: None,
                nominal_frame_rate: number(id::DEFAULT_DURATION)
                    .filter(|&duration| duration > 0)
                    .map(|duration| f64::from(NANOSECONDS) / duration as f64),
                codec_config: codec_config.to_vec(),
            },
        })
    }
}

/// Units before it are pixels, centimetres, inches and the plain relation of the sides.
const UNKNOWN_DISPLAY_UNIT: u32 = 4;

fn parse_video(data: &[u8], entry: &Element) -> VideoTrack {
    let video = entry.child(data, id::VIDEO);
    let number = |id| {
        let value = video.and_then(|video| video.child(data, id)?.unsigned(data));
        value.and_then(|value| u32::try_from(value).ok()).unwrap_or(0)
    };
    let projection = video.and_then(|video| video.child(data, id::PROJECTION));
    let degrees = |id| {
        let angle = projection.and_then(|projection| projection.child(data, id)?.float(data));
        angle.map_or(0, |angle| angle.round() as i32)
    };
    let (width, height) = (number(id::PIXEL_WIDTH), number(id::PIXEL_HEIGHT));
    let shown = (
        width.saturating_sub(number(id::CROP_LEFT).saturating_add(number(id::CROP_RIGHT))),
        height.saturating_sub(number(id::CROP_TOP).saturating_add(number(id::CROP_BOTTOM))),
    );
    let display = (number(id::DISPLAY_WIDTH), number(id::DISPLAY_HEIGHT));
    let is_known = number(id::DISPLAY_UNIT) < UNKNOWN_DISPLAY_UNIT;
    let colour = video.and_then(|video| video.child(data, id::COLOUR));
    VideoTrack {
        codec: VideoCodec::Other(*b"none"),
        width,
        height,
        orientation: Orientation {
            rotation: rotation_of_roll(degrees(id::PROJECTION_ROLL)),
            // the turn around the upright axis comes before the roll
            mirrored: degrees(id::PROJECTION_YAW).abs() == 180,
        },
        pixel_aspect: is_known.then(|| PixelAspect::of_display(display, shown)).flatten(),
        color: colour.map_or_else(ColorInfo::default, |colour| parse_colour(data, &colour)),
        hdr: colour.map_or_else(HdrInfo::default, |colour| light::read(data, &colour)),
        scanning: fields_of(data, video.as_ref()),
    }
}

/// `FlagInterlaced`, whose zero means that nobody knows.
pub(super) const INTERLACED: u64 = 1;
pub(super) const PROGRESSIVE: u64 = 2;

fn fields_of(data: &[u8], video: Option<&Element>) -> Option<Scanning> {
    let number = |id| video.and_then(|video| video.child(data, id)?.unsigned(data));
    match number(id::FLAG_INTERLACED)? {
        INTERLACED => {
            let order = number(id::FIELD_ORDER).and_then(|order| u8::try_from(order).ok());
            Some(order.map_or(Scanning::Interlaced { top_first: None }, Scanning::of_fields))
        }
        PROGRESSIVE => Some(Scanning::Progressive),
        _ => None,
    }
}

fn parse_colour(data: &[u8], colour: &Element) -> ColorInfo {
    let number = |id| colour.child(data, id).and_then(|value| value.unsigned(data));
    let codes = COLOR_CODES.map(|id| {
        number(id)
            .and_then(|code| u8::try_from(code).ok())
            .unwrap_or(UNKNOWN_COLOR)
    });
    ColorInfo::from_h273(number(id::RANGE) == Some(FULL_RANGE), codes)
}

/// The roll turns the picture counterclockwise.
const fn rotation_of_roll(degrees: i32) -> Rotation {
    match degrees {
        -90 | 270 => Rotation::Clockwise90,
        180 | -180 => Rotation::Half,
        90 | -270 => Rotation::Clockwise270,
        _ => Rotation::None,
    }
}

fn parse_audio(data: &[u8], entry: &Element, codec_id: &[u8]) -> TrackKind {
    let audio = entry.child(data, id::AUDIO);
    let rate = audio.and_then(|audio| audio.child(data, id::SAMPLING_FREQUENCY)?.float(data));
    let channels = audio.and_then(|audio| audio.child(data, id::CHANNELS)?.unsigned(data));
    TrackKind::Audio {
        codec: match codec_id {
            b"A_AC3" | b"A_EAC3" => AudioCodec::Ac3,
            b"A_FLAC" => AudioCodec::Flac,
            b"A_OPUS" => AudioCodec::Opus,
            b"A_VORBIS" => AudioCodec::Vorbis,
            id if id.starts_with(b"A_AAC") => AudioCodec::Aac,
            id if id.starts_with(b"A_MPEG/") => AudioCodec::Mpeg,
            id if id.starts_with(b"A_DTS") => AudioCodec::Dts,
            _ => AudioCodec::Other,
        },
        sample_rate: rate.unwrap_or(DEFAULT_SAMPLE_RATE) as u32,
        channels: channels.and_then(|channels| u16::try_from(channels).ok()).unwrap_or(1),
    }
}

/// Codec and what is left of its configuration.
fn video_codec<'a>(id: &[u8], config: &'a [u8]) -> (VideoCodec, &'a [u8]) {
    let codec = match id {
        b"V_MPEG4/ISO/AVC" => VideoCodec::H264,
        b"V_MPEGH/ISO/HEVC" => VideoCodec::Hevc,
        b"V_AV1" => VideoCodec::Av1,
        b"V_VP8" => VideoCodec::Vp8,
        b"V_VP9" => VideoCodec::Vp9,
        b"V_MPEG1" => VideoCodec::Mpeg1,
        b"V_MPEG2" => VideoCodec::Mpeg2,
        b"V_MPEG4/ISO/SP" | b"V_MPEG4/ISO/ASP" | b"V_MPEG4/ISO/AP" => VideoCodec::Mpeg4Part2,
        b"V_MPEG4/MS/V1" => VideoCodec::MsMpeg4V1,
        b"V_MPEG4/MS/V2" => VideoCodec::MsMpeg4V2,
        b"V_MPEG4/MS/V3" => VideoCodec::MsMpeg4V3,
        b"V_FFV1" => VideoCodec::Ffv1,
        b"V_PRORES" => VideoCodec::Prores,
        b"V_THEORA" => VideoCodec::Theora,
        b"V_MJPEG" => VideoCodec::Mjpeg,
        b"V_MS/VFW/FOURCC" => {
            return BitmapInfo::parse(config).map_or((VideoCodec::Other(*b"VFW "), config), |bitmap| {
                (bitmap.codec, bitmap.codec_config)
            });
        }
        b"V_QUICKTIME" => return (quicktime_codec(config), &[]),
        other => {
            let name = other.strip_prefix(b"V_").unwrap_or(other);
            let mut short = *b"    ";
            for (to, from) in short.iter_mut().zip(name) {
                *to = *from;
            }
            VideoCodec::Other(short)
        }
    };
    (codec, config)
}

/// The private data is the sample description of a `QuickTime` file, whose size old files leave out. Codecs that need more
/// from it than their name stay unknown.
fn quicktime_codec(description: &[u8]) -> VideoCodec {
    let name_at = |at: usize| description.get(at..)?.first_chunk::<4>().copied();
    let mut names = [0, size_of::<u32>()].into_iter().filter_map(name_at);
    let by_name = names.clone().find_map(|name| {
        let codec = codec_of(name);
        let is_enough = matches!(
            codec,
            VideoCodec::Dnxhd
                | VideoCodec::Prores
                | VideoCodec::Mjpeg
                | VideoCodec::H263
                | VideoCodec::Mpeg2
                | VideoCodec::Dv
        );
        is_enough.then_some(codec)
    });
    by_name.unwrap_or_else(|| VideoCodec::Other(names.next_back().unwrap_or(*b"QUIC")))
}

fn parse_encodings<'a>(data: &'a [u8], entry: &Element, kind: &TrackKind, is_text: bool) -> Result<Packing<'a>> {
    let Some(encodings) = entry.child(data, id::CONTENT_ENCODINGS) else {
        return Ok(Packing::None);
    };
    let mut encodings = encodings
        .children(data)
        .flatten()
        .filter(|encoding| encoding.id == id::CONTENT_ENCODING);
    let Some(encoding) = encodings.next() else {
        return Ok(Packing::None);
    };
    // one that is not a compression is an encryption
    let compression = encoding.child(data, id::CONTENT_COMPRESSION);
    let algorithm = compression.map(|compression| {
        let algorithm = compression.child(data, id::COMPRESSION_ALGORITHM);
        algorithm.and_then(|algorithm| algorithm.unsigned(data)).unwrap_or(ZLIB)
    });
    let scope = encoding.child(data, id::CONTENT_ENCODING_SCOPE);
    let scope = scope.and_then(|scope| scope.unsigned(data)).unwrap_or(ONLY_FRAMES);
    let is_only_one = encodings.next().is_none();
    let settings = || compression.and_then(|compression| compression.child(data, id::COMPRESSION_SETTINGS));
    match algorithm {
        Some(HEADER_STRIPPING) if is_only_one => {
            Ok(settings().map_or(Packing::None, |settings| Packing::Stripped(settings.payload(data))))
        }
        // drawn subtitles would become several times larger in a new file
        Some(ZLIB) if is_only_one && scope == ONLY_FRAMES && (is_text || !matches!(kind, TrackKind::Other)) => {
            Ok(Packing::Deflated)
        }
        _ if matches!(kind, TrackKind::Video(_)) => Err(Error::Unsupported(
            "Matroska video track that is encrypted or compressed in another way than with zlib".to_owned(),
        )),
        _ => Ok(Packing::Kept),
    }
}

impl<'a> Packing<'a> {
    /// The packet that was stored as the frame at this offset.
    pub(super) fn unpack(self, frame: Cow<'a, [u8]>, offset: usize, limits: Limits) -> Result<Cow<'a, [u8]>> {
        match self {
            Self::Stripped(start) if !start.is_empty() => Ok(Cow::Owned([start, &frame].concat())),
            Self::Deflated if !frame.is_empty() => {
                let most = usize::try_from(limits.max_packet_bytes).unwrap_or(usize::MAX);
                match decompress_to_vec_zlib_with_limit(&frame, most) {
                    Ok(data) => Ok(Cow::Owned(data)),
                    Err(error) if error.status == TINFLStatus::HasMoreOutput => Err(Error::LimitExceeded {
                        what: "block size in bytes",
                        limit: limits.max_packet_bytes,
                    }),
                    Err(_) => Err(Error::Malformed {
                        what: "Matroska block: its compressed data",
                        offset: offset as u64,
                    }),
                }
            }
            _ => Ok(frame),
        }
    }
}

#[cfg(test)]
#[cfg(feature = "rewrite")]
mod tests {
    use super::*;
    use crate::containers::mkv::writer::{write_element, write_unsigned};

    #[test]
    fn video_for_windows_names_the_codec_in_its_header() {
        let mut header = vec![0; 40];
        header[16..20].copy_from_slice(b"XVID");
        header.extend_from_slice(&[1, 2]);
        assert_eq!(
            video_codec(b"V_MS/VFW/FOURCC", &header),
            (VideoCodec::Mpeg4Part2, &[1, 2][..])
        );
    }

    #[test]
    fn zeros_behind_the_name_of_a_codec_do_not_count() {
        let mut entry = Vec::new();
        write_unsigned(&mut entry, id::TRACK_NUMBER, 1);
        write_unsigned(&mut entry, id::TRACK_TYPE, TYPE_VIDEO);
        write_element(&mut entry, id::CODEC_ID, b"V_VP8\0");
        let mut file = Vec::new();
        write_element(&mut file, id::TRACK_ENTRY, &entry);
        let entry = Element {
            id: id::TRACK_ENTRY,
            offset: 0,
            start: file.len() - entry.len(),
            end: Some(file.len()),
        };
        let track = MkvTrack::parse(&file, &entry, SegmentInfo::default()).unwrap();
        let TrackKind::Video(video) = track.info.kind else {
            panic!("not a video");
        };
        assert_eq!(video.codec, VideoCodec::Vp8);
    }

    #[test]
    fn quicktime_names_the_codec_in_its_sample_description() {
        let codec = |description: &[u8]| video_codec(b"V_QUICKTIME", description).0;
        assert_eq!(codec(b"\0\0\0\x5aAVdh\0\0\0\0"), VideoCodec::Dnxhd);
        assert_eq!(codec(b"AVdn\0\0\0\0"), VideoCodec::Dnxhd);
        assert_eq!(codec(b"\0\0\0\x5aSVQ1"), VideoCodec::Other(*b"SVQ1"));
        assert_eq!(codec(&[]), VideoCodec::Other(*b"QUIC"));
    }
}
