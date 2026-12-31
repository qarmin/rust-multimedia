//! Chunks of a file that lost the list which describes its streams.

use std::borrow::Cow;

use super::{
    AviDemuxer, HDRL, STRF, STRH, STRL,
    chunk::{Chunk, FourCc, LIST},
    index::{is_packet, stream_of},
    is_chunk_with_data,
    stream::{
        FORMAT_AAC, FORMAT_AC3, FORMAT_DTS, FORMAT_MP3, FORMAT_MPEG, FORMAT_PCM, LENGTH_AT, RATE_AT, SAMPLE_SIZE_AT,
        SCALE_AT, Stream, TYPE_AUDIO, TYPE_UNKNOWN, TYPE_VIDEO,
    },
    writer::{set, write_chunk},
};
use crate::{
    Cancel, Limits,
    containers::{
        Demuxer,
        undescribed::{MOST_BYTES, MOST_PACKETS, Remains, SoundName},
    },
    error::Result,
    media::{Orientation, Packet, TimeBase, Track, TrackKind, VideoCodec, VideoTrack},
    search::first_place,
};

/// Numbers that streams may have here; hardly any file has more.
const MOST_STREAMS: usize = 10;
/// Chunks in a row that are no accident.
const LEAST_CHUNKS: usize = 5;
const FORMAT_A_LAW: [u8; 2] = 6_u16.to_le_bytes();
const FORMAT_MU_LAW: [u8; 2] = 7_u16.to_le_bytes();
const STREAM_HEADER: usize = 56;

/// What a stream is.
#[derive(Debug, Clone)]
pub(crate) enum StreamKind {
    Unknown,
    Video {
        codec: VideoCodec,
        width: u32,
        height: u32,
        config: Vec<u8>,
        frame_time: TimeBase,
    },
    Sound {
        name: SoundName,
        config: Vec<u8>,
        rate: u32,
        channels: u16,
        /// Of uncompressed sound.
        sample_bytes: u16,
        /// Samples in every chunk, when each holds one frame.
        samples_per_chunk: Option<u32>,
        bytes_per_second: u32,
    },
}

pub(crate) struct Undescribed<'a> {
    pub(crate) remains: Remains<'a>,
    /// Of the chunk where reading begins.
    first: usize,
    /// One more than the largest number of a stream.
    count: usize,
}

impl<'a> AviDemuxer<'a> {
    /// Reads the first chunks without knowing the streams.
    pub(crate) fn undescribed(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Option<Undescribed<'a>> {
        let mut demuxer = Self::empty(data, limits, cancel);
        demuxer.streams = (0..MOST_STREAMS as u32).map(placeholder).collect();
        let next = |offset: usize| {
            let chunk = Chunk::read(data, offset).ok()?;
            let is_of_stream = is_chunk_with_data(chunk.id) && stream_of(chunk.id)? < MOST_STREAMS;
            (is_of_stream && chunk.end <= data.len()).then(|| demuxer.behind(&chunk))
        };
        let is_row = |start: usize| {
            let chunks = std::iter::successors(Some(start), |&start| next(start));
            chunks.take(LEAST_CHUNKS + 1).count() > LEAST_CHUNKS
        };
        let first = first_place(0..data.len(), cancel, is_row)?;
        demuxer.first_movi = first;
        demuxer.rewind();
        let mut names = [None::<FourCc>; MOST_STREAMS];
        let mut packets: Vec<Packet<'a>> = Vec::new();
        let mut bytes = 0;
        while packets.len() < MOST_PACKETS && bytes < MOST_BYTES && !cancel.is_cancelled() {
            match demuxer.next_packet() {
                Ok(Some(packet)) => {
                    bytes += packet.data.len();
                    if let Some(name) = names.get_mut(packet.track as usize) {
                        let [kind, format] = demuxer.last_kind;
                        name.get_or_insert([0, 0, kind, format]);
                    }
                    packets.push(packet);
                }
                Ok(None) => break,
                Err(_) => {}
            }
        }
        let count = names.iter().rposition(Option::is_some)? + 1;
        let tracks = demuxer.streams.into_iter().zip(names).filter_map(|(stream, name)| {
            let name = name.filter(|&name| is_packet(name))?;
            Some(Track {
                kind: kind_of(name),
                ..stream.track
            })
        });
        Some(Undescribed {
            remains: Remains {
                tracks: tracks.collect(),
                packets,
            },
            first,
            count,
        })
    }

    /// Opens the file with a new description.
    pub(crate) fn with_description(
        data: &'a [u8],
        head: &'a [u8],
        first: usize,
        limits: Limits,
        cancel: &Cancel,
    ) -> Result<Self> {
        let mut demuxer = Self::empty(data, limits, cancel);
        demuxer.head = Cow::Borrowed(head);
        let header = Chunk::read(head, 0)?;
        demuxer.header = header;
        demuxer.read_header(&header)?;
        demuxer.first_movi = first;
        demuxer.finish_info();
        demuxer.rewind();
        Ok(demuxer)
    }
}

fn placeholder(number: u32) -> Stream {
    Stream {
        track: Track {
            id: number,
            kind: TrackKind::Other,
            time_base: TimeBase::new(1, 1),
            duration: None,
            packet_count: None,
            byte_count: None,
            nominal_frame_rate: None,
            codec_config: Vec::new(),
        },
        is_left_out: false,
        sample_size: 0,
        start: 0,
        lacks_rate: false,
        is_plain_sound: false,
        silence: 0,
        #[cfg(feature = "convert")]
        format: Vec::new(),
    }
}

/// What the name of its chunks says about a stream.
fn kind_of(name: FourCc) -> TrackKind {
    match name {
        [_, _, b'd', b'c' | b'b'] => TrackKind::Video(VideoTrack {
            codec: VideoCodec::Other(*b"none"),
            width: 0,
            height: 0,
            orientation: Orientation::UPRIGHT,
            pixel_aspect: None,
            color: Default::default(),
            hdr: Default::default(),
            scanning: None,
        }),
        [_, _, b'w', b'b'] => TrackKind::Audio {
            codec: crate::media::AudioCodec::Other,
            sample_rate: 0,
            channels: 0,
        },
        _ => TrackKind::Other,
    }
}

impl Undescribed<'_> {
    /// The list with the description of these streams, and the chunk where reading begins.
    pub(crate) fn describe(&self, kinds: &[(u32, StreamKind)]) -> (Vec<u8>, usize) {
        let mut lists = HDRL.to_vec();
        for number in 0..self.count as u32 {
            let known = kinds.iter().find(|(track, _)| *track == number);
            let mut list = STRL.to_vec();
            let (header, format) = match known {
                Some((_, kind)) => kind.describe(),
                None => StreamKind::Unknown.describe(),
            };
            write_chunk(&mut list, STRH, &header);
            write_chunk(&mut list, STRF, &format);
            write_chunk(&mut lists, LIST, &list);
        }
        let mut head = Vec::new();
        write_chunk(&mut head, LIST, &lists);
        (head, self.first)
    }
}

const fn name_of(codec: VideoCodec) -> FourCc {
    match codec {
        VideoCodec::H264 => *b"H264",
        VideoCodec::Hevc => *b"HEVC",
        VideoCodec::Av1 => *b"AV01",
        VideoCodec::Dv => *b"dvsd",
        VideoCodec::Vp8 => *b"VP80",
        VideoCodec::Vp9 => *b"VP90",
        VideoCodec::Mpeg1 => *b"MPG1",
        VideoCodec::Mpeg2 => *b"MPG2",
        // players take other names as a sign of the rounding of that encoder
        VideoCodec::Mpeg4Part2 => *b"FMP4",
        _ => *b"MJPG",
    }
}

impl StreamKind {
    /// `AVISTREAMHEADER`, and `BITMAPINFOHEADER` or `WAVEFORMATEX`.
    fn describe(&self) -> (Vec<u8>, Vec<u8>) {
        const QUALITY_AT: usize = 40;
        const HANDLER_AT: std::ops::Range<usize> = 4..8;
        const SIZE_AT: usize = 52;
        let mut header = vec![0; STREAM_HEADER];
        let mut name = |kind: FourCc| header.splice(..kind.len(), kind).count();
        match self {
            Self::Unknown => {
                name(TYPE_UNKNOWN);
                (header, Vec::new())
            }
            Self::Video {
                codec,
                width,
                height,
                config,
                frame_time,
            } => {
                name(TYPE_VIDEO);
                header.splice(HANDLER_AT, name_of(*codec));
                set(&mut header, SCALE_AT, frame_time.numerator);
                set(&mut header, RATE_AT, frame_time.denominator);
                set(&mut header, LENGTH_AT, 0);
                set(&mut header, QUALITY_AT, u32::MAX);
                set(&mut header, SIZE_AT, height << 16 | width & 0xFFFF);
                (header, bitmap(*codec, *width, *height, config))
            }
            Self::Sound {
                name: sound,
                config,
                rate,
                channels,
                sample_bytes,
                samples_per_chunk,
                bytes_per_second,
            } => {
                name(TYPE_AUDIO);
                let block = match (samples_per_chunk, sound) {
                    (Some(samples), _) => *samples as u16,
                    (None, SoundName::Plain | SoundName::Law { .. }) => sample_bytes * channels,
                    (None, _) => 1,
                };
                let (scale, ticks, size) = match samples_per_chunk {
                    Some(samples) => (*samples, *rate, 0),
                    None => (block.into(), *bytes_per_second, block.into()),
                };
                set(&mut header, SCALE_AT, scale);
                set(&mut header, RATE_AT, ticks);
                set(&mut header, SAMPLE_SIZE_AT, size);
                set(&mut header, QUALITY_AT, u32::MAX);
                let tag = match sound {
                    SoundName::Plain => FORMAT_PCM,
                    SoundName::Law { is_a: true } => FORMAT_A_LAW,
                    SoundName::Law { is_a: false } => FORMAT_MU_LAW,
                    SoundName::Aac => FORMAT_AAC,
                    SoundName::Ac3 | SoundName::EnhancedAc3 => FORMAT_AC3,
                    SoundName::Dts => FORMAT_DTS,
                    SoundName::Mpeg(3) => FORMAT_MP3,
                    _ => FORMAT_MPEG,
                };
                let mut format = tag.to_vec();
                format.extend(channels.to_le_bytes());
                format.extend(rate.to_le_bytes());
                format.extend(bytes_per_second.to_le_bytes());
                format.extend(block.to_le_bytes());
                format.extend((sample_bytes * 8).to_le_bytes());
                format.extend(more_of_format(*sound, config, block));
                (header, format)
            }
        }
    }
}

fn bitmap(codec: VideoCodec, width: u32, height: u32, config: &[u8]) -> Vec<u8> {
    const SIZE: usize = 40;
    const PLANES_AND_BITS: u32 = 24 << 16 | 1;
    let mut format = Vec::new();
    for value in [(SIZE + config.len()) as u32, width, height, PLANES_AND_BITS] {
        format.extend(value.to_le_bytes());
    }
    format.extend(name_of(codec));
    format.extend(width.saturating_mul(height).saturating_mul(3).to_le_bytes());
    format.resize(SIZE, 0);
    format.extend_from_slice(config);
    format
}

/// `cbSize` and what follows it: `MPEGLAYER3WAVEFORMAT` or the settings of the codec.
fn more_of_format(sound: SoundName, config: &[u8], block: u16) -> Vec<u8> {
    const LAYER_3_ID: [u8; 2] = 1_u16.to_le_bytes();
    /// Whether frames are padded: as the rate needs it.
    const PADDING: [u8; 4] = 2_u32.to_le_bytes();
    const ONE_FRAME: [u8; 2] = 1_u16.to_le_bytes();
    const NO_DELAY: [u8; 2] = [0; 2];
    let more = match sound {
        SoundName::Mpeg(3) => [&LAYER_3_ID[..], &PADDING, &block.to_le_bytes(), &ONE_FRAME, &NO_DELAY].concat(),
        _ => config.to_vec(),
    };
    let mut out = (more.len() as u16).to_le_bytes().to_vec();
    out.extend(more);
    out
}
