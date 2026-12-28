//! Everything in front of the first `movi` list, with the places of what is known only at the end.

use super::{INDEXES_BYTES, chunk, list, put32};
use crate::encoders::{
    common::{Codec, Error, Result, VideoStream},
    mux::sound::{SoundCodec, SoundStream},
};

const FLAG_HAS_INDEX: u32 = 0x10;
const INFO_HEADER_SIZE: u32 = 40;
const BITS_PER_PIXEL: u16 = 24;
const MICROS: u64 = 1_000_000;
const CHUNK_HEADER: usize = 8;
/// The best quality a stream header can ask for, or nothing said.
const ANY_QUALITY: u32 = u32::MAX;
/// Matroska names of the texts that the `INFO` list has a place for.
const TEXTS: [(&str, [u8; 4]); 8] = [
    ("TITLE", *b"INAM"),
    ("ARTIST", *b"IART"),
    ("GENRE", *b"IGNR"),
    ("DATE", *b"ICRD"),
    ("DATE_RELEASED", *b"ICRD"),
    ("COMMENT", *b"ICMT"),
    ("DESCRIPTION", *b"ISBJ"),
    ("COPYRIGHT", *b"ICOP"),
];

/// Places of the fields of a stream.
#[derive(Debug, Clone, Copy)]
pub(super) struct TrackPlaces {
    pub(super) scale: u64,
    pub(super) length: u64,
    pub(super) buffer: u64,
    /// Where the format of the stream begins.
    pub(super) format: u64,
    /// The room for the index of the indexes.
    pub(super) indexes: u64,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Places {
    /// Of the pictures in the first list, and in all of them.
    pub(super) first_frames: u64,
    pub(super) all_frames: u64,
    pub(super) buffer: u64,
}

pub(super) struct Head {
    pub(super) bytes: Vec<u8>,
    pub(super) places: Places,
    pub(super) video: TrackPlaces,
    pub(super) sound: Option<TrackPlaces>,
}

fn fourcc(codec: Codec) -> &'static [u8; 4] {
    match codec {
        Codec::H264 => b"H264",
        // not XVID: decoders take the transform of Xvid for it, which rounds in another way than the one of the encoder
        Codec::Mpeg4 => b"FMP4",
        Codec::Mpeg2 => b"MPG2",
        Codec::Ffv1 => b"FFV1",
        Codec::Mjpeg | Codec::Hevc | Codec::Av1 | Codec::Vp8 | Codec::Vp9 => b"MJPG",
    }
}

/// The list with the texts, empty without any. Fails for a name that it has no place for.
pub(crate) fn texts(tags: &[(String, String)]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    if tags.is_empty() {
        return Ok(out);
    }
    let mut texts = Vec::new();
    for (name, value) in tags {
        let known = TEXTS.iter().find(|(known, _)| name.eq_ignore_ascii_case(known));
        let &(_, id) = known.ok_or_else(|| Error::Unsupported(format!("the tag {name} in AVI")))?;
        let mut text = value.replace('\0', "").into_bytes();
        text.push(0);
        chunk(&mut texts, id, &text);
    }
    list(&mut out, *b"INFO", |out| out.extend_from_slice(&texts));
    Ok(out)
}

/// Whether AVI has a usual way to hold the sound.
pub(crate) const fn holds(codec: SoundCodec) -> bool {
    matches!(codec, SoundCodec::Mp3)
}

/// A list with the header of a stream, whose length and largest chunk are not known yet.
fn stream_list(out: &mut Vec<u8>, kind: [u8; 4], handler: [u8; 4], fields: StreamFields, format: &[u8]) -> TrackPlaces {
    const SCALE_AT: usize = 20;
    const LENGTH_AT: usize = 32;
    const BUFFER_AT: usize = 36;
    const FRAME: [u8; 8] = [0; 8];
    let mut places = TrackPlaces {
        scale: 0,
        length: 0,
        buffer: 0,
        format: 0,
        indexes: 0,
    };
    list(out, *b"strl", |out| {
        let mut header = [kind, handler].concat();
        let StreamFields { scale, rate, buffer } = fields;
        put32(&mut header, &[0, 0, 0, scale, rate, 0, 0, buffer, ANY_QUALITY, 0]);
        header.extend_from_slice(&FRAME);
        let start = out.len() + CHUNK_HEADER;
        places.scale = (start + SCALE_AT) as u64;
        places.length = (start + LENGTH_AT) as u64;
        places.buffer = (start + BUFFER_AT) as u64;
        chunk(out, *b"strh", &header);
        places.format = (out.len() + CHUNK_HEADER) as u64;
        chunk(out, *b"strf", format);
        places.indexes = out.len() as u64;
        chunk(out, *b"JUNK", &[0; INDEXES_BYTES]);
    });
    places
}

#[derive(Clone, Copy)]
struct StreamFields {
    scale: u32,
    rate: u32,
    buffer: u32,
}

/// `BITMAPINFOHEADER`.
fn video_format(stream: &VideoStream, image_size: u32) -> Vec<u8> {
    // the headers of the other codecs are in their packets
    let extra: &[u8] = match stream.codec {
        Codec::Ffv1 => &stream.codec_config,
        _ => &[],
    };
    let mut format = Vec::new();
    put32(
        &mut format,
        &[INFO_HEADER_SIZE + extra.len() as u32, stream.width, stream.height],
    );
    format.extend_from_slice(&1_u16.to_le_bytes());
    format.extend_from_slice(&BITS_PER_PIXEL.to_le_bytes());
    format.extend_from_slice(fourcc(stream.codec));
    put32(&mut format, &[image_size, 0, 0, 0, 0]);
    format.extend_from_slice(extra);
    format
}

/// `MPEGLAYER3WAVEFORMAT` for frames of changing sizes. The bytes in a second are filled in at the end.
fn sound_format(stream: &SoundStream) -> Vec<u8> {
    const FORMAT_MP3: u16 = 0x55;
    /// What other programs take for a sign that every chunk is one frame, whatever its size.
    const BLOCK: u16 = 1152;
    const EXTRA_BYTES: u16 = 12;
    const ID_MPEG: u16 = 1;
    const FRAMES_IN_CHUNK: u16 = 1;
    let mut format = Vec::new();
    let put16 = |format: &mut Vec<u8>, values: &[u16]| {
        for value in values {
            format.extend_from_slice(&value.to_le_bytes());
        }
    };
    put16(&mut format, &[FORMAT_MP3, stream.channels]);
    put32(&mut format, &[stream.sample_rate, 0]);
    put16(&mut format, &[BLOCK, 0, EXTRA_BYTES, ID_MPEG]);
    put32(&mut format, &[0]);
    put16(&mut format, &[BLOCK, FRAMES_IN_CHUNK, 0]);
    format
}

/// Ends with the type of the `movi` list.
pub(super) fn head(stream: &VideoStream, sound: Option<&SoundStream>, texts: &[u8]) -> Head {
    const FRAMES_AT: usize = 16;
    const MAIN_BUFFER_AT: usize = 28;
    let (scale, rate) = (stream.frame_duration.numerator, stream.frame_duration.denominator);
    let micros = (u64::from(scale) * MICROS / u64::from(rate)) as u32;
    let image_size = stream.width * stream.height * 3;
    let mut places = Places {
        first_frames: 0,
        all_frames: 0,
        buffer: 0,
    };
    let mut tracks = Vec::new();
    let mut bytes = b"RIFF\0\0\0\0AVI ".to_vec();
    list(&mut bytes, *b"hdrl", |out| {
        let streams = 1 + u32::from(sound.is_some());
        let mut main = Vec::new();
        put32(&mut main, &[micros, 0, 0, FLAG_HAS_INDEX, 0, 0, streams, image_size]);
        put32(&mut main, &[stream.width, stream.height, 0, 0, 0, 0]);
        places.first_frames = (out.len() + CHUNK_HEADER + FRAMES_AT) as u64;
        places.buffer = (out.len() + CHUNK_HEADER + MAIN_BUFFER_AT) as u64;
        chunk(out, *b"avih", &main);
        let fields = StreamFields {
            scale,
            rate,
            buffer: image_size,
        };
        let format = video_format(stream, image_size);
        tracks.push(stream_list(out, *b"vids", *fourcc(stream.codec), fields, &format));
        if let Some(sound) = sound {
            let fields = StreamFields {
                // samples in a frame, which the first one tells
                scale: 1,
                rate: sound.sample_rate,
                buffer: 0,
            };
            tracks.push(stream_list(out, *b"auds", [0; 4], fields, &sound_format(sound)));
        }
        list(out, *b"odml", |out| {
            places.all_frames = (out.len() + CHUNK_HEADER) as u64;
            chunk(out, *b"dmlh", &[0; 4]);
        });
    });
    bytes.extend_from_slice(texts);
    bytes.extend_from_slice(b"LIST\0\0\0\0movi");
    Head {
        bytes,
        places,
        video: tracks[0],
        sound: tracks.get(1).copied(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_end_with_a_zero() {
        let tag = |name: &str| (name.to_owned(), "abc".to_owned());
        assert_eq!(
            texts(&[tag("title")]).unwrap(),
            b"LIST\x10\0\0\0INFOINAM\x04\0\0\0abc\0"
        );
        texts(&[tag("SYNOPSIS")]).unwrap_err();
        assert!(texts(&[]).unwrap().is_empty());
    }

    #[test]
    fn the_format_of_mp3_has_its_size() {
        let stream = SoundStream {
            codec: SoundCodec::Mp3,
            sample_rate: 44_100,
            channels: 2,
            lead: 0,
            codec_config: Vec::new(),
        };
        let format = sound_format(&stream);
        assert_eq!(format.len(), 18 + 12);
        assert_eq!(format[..8], [0x55, 0, 2, 0, 0x44, 0xAC, 0, 0]);
        assert_eq!(format[16..20], [12, 0, 1, 0]);
    }
}
