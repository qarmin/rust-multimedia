//! What the header of a file tells about one of its streams.

use std::time::Duration;

use super::{
    STRF, STRH,
    chunk::{Chunk, FourCc},
};
use crate::{
    containers::fourcc::{BitmapInfo, codec_of},
    error::{Error, Result},
    media::{AudioCodec, Orientation, PixelAspect, TimeBase, Track, TrackKind, VideoCodec, VideoTrack},
    reader::ByteReader,
};

/// Stands in descriptions that are made anew.
pub(super) const TYPE_UNKNOWN: FourCc = *b"none";
pub(super) const TYPE_VIDEO: FourCc = *b"vids";
/// Frames of DV together with the sound in them.
pub(super) const TYPE_INTERLEAVED: FourCc = *b"iavs";
pub(super) const VPRP: FourCc = *b"vprp";
const HANDLER_AT: usize = 4;
pub(super) const SCALE_AT: usize = 20;
pub(super) const RATE_AT: usize = 24;
pub(super) const START_AT: usize = 28;
pub(super) const LENGTH_AT: usize = 32;
pub(super) const SAMPLE_SIZE_AT: usize = 44;
pub(super) const TYPE_AUDIO: FourCc = *b"auds";
/// Of sound, in the `WAVEFORMATEX`.
pub(super) const FORMAT_AAC: [u8; 2] = 0xFF_u16.to_le_bytes();
pub(super) const FORMAT_AC3: [u8; 2] = 0x2000_u16.to_le_bytes();
pub(super) const FORMAT_DTS: [u8; 2] = 0x2001_u16.to_le_bytes();
pub(super) const FORMAT_MPEG: [u8; 2] = 0x50_u16.to_le_bytes();
pub(super) const FORMAT_MP3: [u8; 2] = 0x55_u16.to_le_bytes();
pub(super) const FORMAT_PCM: [u8; 2] = 1_u16.to_le_bytes();
#[cfg(feature = "rewrite")]
const FORMAT_FLOAT: [u8; 2] = 3_u16.to_le_bytes();
/// Bits of a sample in a `WAVEFORMATEX`. Samples of 8 bits have no sign, all others have one.
#[cfg(feature = "rewrite")]
const BITS_AT: usize = 14;
#[cfg(feature = "rewrite")]
const UNSIGNED_BITS: [u8; 2] = 8_u16.to_le_bytes();
#[cfg(feature = "rewrite")]
const UNSIGNED_SILENCE: u8 = 0x80;
/// Bytes of a sample of all channels.
pub(super) const BLOCK_AT: usize = 12;
/// The format is in a longer structure.
const FORMAT_EXTENSIBLE: [u8; 2] = 0xFFFE_u16.to_le_bytes();
/// Bytes of a `WAVEFORMATEX` in front of what a codec adds.
const WAVE_FORMAT: usize = 18;
/// The same with the longer structure.
const LONG_WAVE_FORMAT: usize = 40;
const SUBFORMAT_AT: usize = 24;

#[derive(Debug, Clone)]
pub(super) struct Stream {
    pub(super) track: Track,
    /// Nobody knows what it is.
    pub(super) is_left_out: bool,
    /// Bytes of one tick for sound with a constant rate, zero when every chunk is one tick.
    pub(super) sample_size: u32,
    /// Ticks before the first chunk.
    pub(super) start: i64,
    /// The header does not tell how fast sound is played, so every chunk is taken for one frame.
    #[cfg(feature = "rewrite")]
    pub(super) lacks_rate: bool,
    /// Uncompressed, so that it can be cut anywhere between two ticks.
    #[cfg(feature = "rewrite")]
    pub(super) is_plain_sound: bool,
    /// What a sample of uncompressed sound is where nothing is to be heard.
    #[cfg(feature = "rewrite")]
    pub(super) silence: u8,
    /// `WAVEFORMATEX` of sound, `BITMAPINFOHEADER` of pictures.
    #[cfg(feature = "convert")]
    pub(super) format: Vec<u8>,
}

/// From the video properties of `OpenDML`: the shape of the picture, height in the low half, and its size.
fn aspect_of_properties(properties: &[u8]) -> Option<PixelAspect> {
    const ASPECT_AT: usize = 20;
    const UNKNOWN: u32 = u32::MAX;
    let mut reader = ByteReader::new(properties.get(ASPECT_AT..)?, 0, "AVI video properties");
    let aspect = reader.u32_le().ok().filter(|&aspect| aspect != UNKNOWN)?;
    let size = (reader.u32_le().ok()?, reader.u32_le().ok()?);
    PixelAspect::of_display((aspect >> 16, aspect & 0xFFFF), size)
}

pub(super) fn parse_stream(data: &[u8], list: &Chunk, number: u32) -> Result<Stream> {
    let malformed = || Error::Malformed {
        what: "AVI stream header",
        offset: list.offset as u64,
    };
    let header = list.child(data, STRH).ok_or_else(malformed)?.payload(data);
    let format = list
        .child(data, STRF)
        .map(|format| format.payload(data))
        .unwrap_or_default();
    let field = |at: usize| {
        let bytes = header.get(at..).and_then(|rest| rest.first_chunk::<4>());
        bytes.map(|bytes| u32::from_le_bytes(*bytes)).ok_or_else(malformed)
    };
    let of_frames = frame_rate_of_sound(header, format).filter(|_| matches!(field(RATE_AT), Ok(0)));
    let (scale, rate) = match of_frames {
        Some(rate) => rate,
        None => (field(SCALE_AT)?.max(1), field(RATE_AT)?.max(1)),
    };
    let length = field(LENGTH_AT)?;
    let base = TimeBase::new(scale, rate);
    let mut codec_config = Vec::new();
    let mut sample_size = 0;
    #[cfg(feature = "rewrite")]
    let (mut is_plain_sound, mut silence) = (false, 0);
    let kind = match header.first_chunk() {
        Some(&TYPE_VIDEO) => {
            let bitmap = BitmapInfo::parse(format);
            if let Some(bitmap) = bitmap.as_ref().filter(|bitmap| has_known_config(bitmap)) {
                codec_config = bitmap.codec_config.to_vec();
            }
            TrackKind::Video(VideoTrack {
                codec: bitmap
                    .as_ref()
                    .map_or(VideoCodec::Other(*b"none"), |bitmap| bitmap.codec),
                width: bitmap.as_ref().map_or(0, |bitmap| bitmap.width),
                height: bitmap.as_ref().map_or(0, |bitmap| bitmap.height),
                orientation: Orientation::UPRIGHT,
                pixel_aspect: list
                    .child(data, VPRP)
                    .and_then(|chunk| aspect_of_properties(chunk.payload(data))),
                color: Default::default(),
                hdr: Default::default(),
                scanning: None,
            })
        }
        // the description behind the header only tells about the sound
        Some(&TYPE_INTERLEAVED) => {
            const FIELDS_50: u32 = 25;
            let handler = header.get(HANDLER_AT..).and_then(|rest| rest.first_chunk::<4>());
            TrackKind::Video(VideoTrack {
                codec: codec_of(*handler.ok_or_else(malformed)?),
                width: 720,
                height: if rate.div_ceil(scale) == FIELDS_50 { 576 } else { 480 },
                orientation: Orientation::UPRIGHT,
                pixel_aspect: None,
                color: Default::default(),
                hdr: Default::default(),
                scanning: None,
            })
        }
        Some(&TYPE_AUDIO) => {
            sample_size = if of_frames.is_some() { 0 } else { field(SAMPLE_SIZE_AT)? };
            let short = |at: usize| format.get(at..).and_then(|rest| rest.first_chunk::<2>());
            #[cfg(feature = "rewrite")]
            {
                is_plain_sound = sample_size > 0 && matches!(short(0), Some(&(FORMAT_PCM | FORMAT_FLOAT)));
                if is_plain_sound && short(BITS_AT) == Some(&UNSIGNED_BITS) {
                    silence = UNSIGNED_SILENCE;
                }
            }
            let long = format.get(4..).and_then(|rest| rest.first_chunk::<4>());
            let (tag, settings_at) = match short(0) {
                Some(&FORMAT_EXTENSIBLE) => (short(SUBFORMAT_AT), LONG_WAVE_FORMAT),
                tag => (tag, WAVE_FORMAT),
            };
            if tag == Some(&FORMAT_AAC) {
                codec_config = format.get(settings_at..).unwrap_or_default().to_vec();
            }
            TrackKind::Audio {
                codec: match tag {
                    // without settings every frame has a header
                    Some(&FORMAT_AAC) if codec_config.is_empty() => AudioCodec::AacStream,
                    Some(&FORMAT_AAC) => AudioCodec::Aac,
                    Some(&FORMAT_AC3) => AudioCodec::Ac3Stream,
                    Some(&(FORMAT_MPEG | FORMAT_MP3)) => AudioCodec::MpegStream,
                    Some(&FORMAT_DTS) => AudioCodec::Dts,
                    _ => AudioCodec::Other,
                },
                channels: short(2).map_or(0, |bytes| u16::from_le_bytes(*bytes)),
                sample_rate: long.map_or(0, |bytes| u32::from_le_bytes(*bytes)),
            }
        }
        _ => TrackKind::Other,
    };
    let is_video = matches!(kind, TrackKind::Video(_));
    // only sound may begin late: pictures are counted from the first one by everything that reads their times here
    let start = if is_video { 0 } else { i64::from(field(START_AT)?) };
    Ok(Stream {
        is_left_out: header.starts_with(&TYPE_UNKNOWN),
        #[cfg(feature = "convert")]
        format: format.to_vec(),
        sample_size,
        start,
        #[cfg(feature = "rewrite")]
        lacks_rate: of_frames.is_some(),
        #[cfg(feature = "rewrite")]
        is_plain_sound,
        #[cfg(feature = "rewrite")]
        silence,
        track: Track {
            id: number,
            kind,
            time_base: base,
            duration: Duration::try_from_secs_f64(base.seconds(i64::from(length)))
                .ok()
                .filter(|duration| !duration.is_zero()),
            packet_count: is_video.then_some(u64::from(length)),
            byte_count: None,
            nominal_frame_rate: is_video.then(|| f64::from(rate) / f64::from(scale)),
            codec_config,
        },
    })
}

/// Samples in a frame and in a second. `GStreamer` writes the speed of compressed sound only when it finishes a file, and puts one
/// frame into every chunk.
fn frame_rate_of_sound(header: &[u8], format: &[u8]) -> Option<(u32, u32)> {
    const LOWEST_FULL_RATE: u32 = 32_000;
    if !header.starts_with(&TYPE_AUDIO) {
        return None;
    }
    let rate = u32::from_le_bytes(*format.get(4..)?.first_chunk()?);
    let samples = match *format.first_chunk()? {
        FORMAT_MP3 if rate < LOWEST_FULL_RATE => 576,
        FORMAT_MPEG | FORMAT_MP3 => 1152,
        FORMAT_AC3 => 1536,
        FORMAT_AAC => 1024,
        _ => return None,
    };
    (rate > 0).then_some((samples, rate))
}

/// Some cameras (`SMV2`) keep settings of their own where the parameter sets belong. A record begins with its version 1,
/// parameter sets begin with a start code.
fn has_known_config(bitmap: &BitmapInfo) -> bool {
    const HIGHEST_FIRST_BYTE: u8 = 1;
    let is_checked = matches!(bitmap.codec, VideoCodec::H264 | VideoCodec::Hevc);
    !is_checked
        || bitmap
            .codec_config
            .first()
            .is_none_or(|&first| first <= HIGHEST_FIRST_BYTE)
}
