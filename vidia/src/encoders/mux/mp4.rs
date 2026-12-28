//! MP4: `ftyp`, one `mdat` that grows while packets arrive, and the `moov` behind it, or in front where room was kept.

mod fragments;
mod sound;
mod tags;

use std::io::{self, Read, Seek, SeekFrom, Write};

use self::sound::{SOUND_TRACK_ID, SoundTrack};
pub(super) use self::{fragments::FragmentedMuxer, tags::user_data};
use crate::encoders::{
    common::{Codec, EncodedPacket, FrameDuration, VideoStream},
    mux::sound::SoundStream,
};

/// Profile 0, level 1.0, 8 bit 4:2:0, BT.709 colours, no initialisation data.
const VPCC_VERSION: u32 = 1 << 24;
const VPCC_BODY: [u8; 8] = [0, 10, 0x82, 1, 1, 1, 0, 0];
const FTYP: &[u8] = b"isom\0\0\x02\0isomiso2avc1mp41";
const MATRIX: [u32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];
const ENTRY_NAME_BYTES: usize = 32;
const FIXED_16_16: u32 = 0x0001_0000;
const NORMAL_SPEED: u32 = FIXED_16_16;
const LANGUAGE_UNDETERMINED: u16 = 0x55C4;
const DEPTH_COLOR: u16 = 0x18;
const NO_COLOR_TABLE: u16 = 0xFFFF;
const TRACK_ENABLED_IN_MOVIE: u32 = 3;
const TRACK_ID: u32 = 1;
/// Size and name of a box.
const BOX_HEADER: usize = 8;

#[derive(Debug, Clone, Copy)]
struct Sample {
    offset: u64,
    size: u32,
    key: bool,
    /// Presentation less decoding time in frames.
    delay: u32,
}

pub(super) struct Mp4Muxer<W: Write + Seek> {
    writer: W,
    stream: VideoStream,
    samples: Vec<Sample>,
    sound: Option<SoundTrack>,
    /// The last box of `moov`, see [`user_data`].
    user_data: Vec<u8>,
    position: u64,
    /// Bytes of an empty box behind `ftyp`, which `moov` can take the place of.
    room: u32,
}

/// Enough for a movie box with so many pictures, whatever their order.
fn room_for(pictures: u32, stream: &VideoStream, sound: Option<&SoundStream>) -> u32 {
    /// All boxes with a single sample take less.
    const FIXED: u32 = 1024;
    /// Size, place in 64 bits, delay with its run and number among the key pictures.
    const PER_PICTURE: u32 = 4 + 8 + 8 + 4;
    let settings = u32::try_from(stream.codec_config.len()).unwrap_or(u32::MAX);
    pictures
        .saturating_mul(PER_PICTURE)
        .saturating_add(sound.map_or(0, |sound| room_for_sound(pictures, stream, sound)))
        .saturating_add(settings)
        .saturating_add(FIXED)
}

/// The same for the sound that is as long as so many pictures. With shorter packets the index may be at the end.
fn room_for_sound(pictures: u32, stream: &VideoStream, sound: &SoundStream) -> u32 {
    const FIXED: u32 = 1024;
    /// Of Opus with its usual 20 milliseconds; other codecs have more.
    const SAMPLES_OF_PACKET: u64 = 960;
    /// Size and place in 64 bits.
    const PER_PACKET: u32 = 4 + 8;
    let FrameDuration { numerator, denominator } = stream.frame_duration;
    let seconds = (u64::from(pictures) * u64::from(numerator)).div_ceil(u64::from(denominator.max(1)));
    let samples = seconds.saturating_mul(u64::from(sound.sample_rate)) + u64::from(sound.lead);
    let packets = u32::try_from(samples / SAMPLES_OF_PACKET + 1).unwrap_or(u32::MAX);
    let settings = u32::try_from(sound.codec_config.len()).unwrap_or(u32::MAX);
    packets
        .saturating_mul(PER_PACKET)
        .saturating_add(settings)
        .saturating_add(FIXED)
}

fn write_box(out: &mut Vec<u8>, kind: [u8; 4], fill: impl FnOnce(&mut Vec<u8>)) {
    let start = out.len();
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&kind);
    fill(out);
    let size = (out.len() - start) as u32;
    out[start..start + 4].copy_from_slice(&size.to_be_bytes());
}

fn full_box(out: &mut Vec<u8>, kind: [u8; 4], flags: u32, fill: impl FnOnce(&mut Vec<u8>)) {
    write_box(out, kind, |out| {
        out.extend_from_slice(&flags.to_be_bytes());
        fill(out);
    });
}

const OBJECT_MPEG4_VISUAL: u8 = 0x20;
const OBJECT_MPEG2_MAIN: u8 = 0x61;
const OBJECT_MPEG1: u8 = 0x6A;
const TAG_ES: u8 = 0x03;
const TAG_DECODER_CONFIG: u8 = 0x04;
const TAG_DECODER_SPECIFIC: u8 = 0x05;
const TAG_SL_CONFIG: u8 = 0x06;
const STREAM_TYPE_VISUAL: u8 = 0x11;

/// A descriptor with its length in the four byte form, which every parser takes.
fn descriptor(out: &mut Vec<u8>, tag: u8, body: &[u8]) {
    let length = body.len() as u32;
    out.push(tag);
    out.extend_from_slice(&[0x80 | (length >> 21) as u8 & 0x7F, 0x80 | (length >> 14) as u8 & 0x7F]);
    out.extend_from_slice(&[0x80 | (length >> 7) as u8 & 0x7F, length as u8 & 0x7F]);
    out.extend_from_slice(body);
}

/// `esds`: the way MPEG-4 Part 2, MPEG-2 and MPEG-1 video are described in MP4 files, and the sound of these standards.
fn descriptors(out: &mut Vec<u8>, object: u8, stream_type: u8, config: &[u8]) {
    let mut decoder = vec![object, stream_type, 0, 0, 0];
    decoder.extend_from_slice(&[0; 8]);
    if !config.is_empty() {
        descriptor(&mut decoder, TAG_DECODER_SPECIFIC, config);
    }
    let mut stream = vec![0, 1, 0];
    descriptor(&mut stream, TAG_DECODER_CONFIG, &decoder);
    descriptor(&mut stream, TAG_SL_CONFIG, &[2]);
    full_box(out, *b"esds", 0, |out| descriptor(out, TAG_ES, &stream));
}

fn put32(out: &mut Vec<u8>, values: &[u32]) {
    for value in values {
        out.extend_from_slice(&value.to_be_bytes());
    }
}

/// `VisualSampleEntry`, with the boxes that `settings` writes at its end.
pub(super) fn visual_entry(out: &mut Vec<u8>, kind: [u8; 4], size: (u32, u32), settings: impl FnOnce(&mut Vec<u8>)) {
    write_box(out, kind, |out| {
        out.extend_from_slice(&[0; 6]);
        out.extend_from_slice(&1_u16.to_be_bytes());
        out.extend_from_slice(&[0; 16]);
        out.extend_from_slice(&(size.0 as u16).to_be_bytes());
        out.extend_from_slice(&(size.1 as u16).to_be_bytes());
        put32(out, &[0x0048_0000, 0x0048_0000, 0]);
        out.extend_from_slice(&1_u16.to_be_bytes());
        out.extend_from_slice(&[0; ENTRY_NAME_BYTES]);
        out.extend_from_slice(&DEPTH_COLOR.to_be_bytes());
        out.extend_from_slice(&NO_COLOR_TABLE.to_be_bytes());
        settings(out);
    });
}

/// The same as [`sample_entry`] for MPEG-1, which has no encoder.
pub(super) fn mpeg1_entry(out: &mut Vec<u8>, size: (u32, u32), config: &[u8]) {
    visual_entry(out, *b"mp4v", size, |out| {
        descriptors(out, OBJECT_MPEG1, STREAM_TYPE_VISUAL, config);
    });
}

/// What describes the video in `stsd`; `extras` are boxes behind the settings of the codec.
pub(super) fn sample_entry(out: &mut Vec<u8>, stream: &VideoStream, extras: &[u8]) {
    let kind = match stream.codec {
        Codec::H264 => *b"avc1",
        Codec::Vp8 => *b"vp08",
        Codec::Vp9 => *b"vp09",
        Codec::Hevc => *b"hvc1",
        Codec::Av1 => *b"av01",
        Codec::Mjpeg => *b"jpeg",
        Codec::Mpeg4 | Codec::Mpeg2 => *b"mp4v",
        Codec::Ffv1 => *b"FFV1",
    };
    visual_entry(out, kind, (stream.width, stream.height), |out| {
        match stream.codec {
            Codec::H264 => write_box(out, *b"avcC", |out| out.extend_from_slice(&stream.codec_config)),
            Codec::Hevc => write_box(out, *b"hvcC", |out| out.extend_from_slice(&stream.codec_config)),
            Codec::Av1 => write_box(out, *b"av1C", |out| out.extend_from_slice(&stream.codec_config)),
            Codec::Vp8 | Codec::Vp9 => {
                // the encoder of VP8 leaves it empty
                let known = Some(stream.codec_config.as_slice()).filter(|config| !config.is_empty());
                full_box(out, *b"vpcC", VPCC_VERSION, |out| {
                    out.extend_from_slice(known.unwrap_or(&VPCC_BODY));
                });
            }
            Codec::Mpeg4 => descriptors(out, OBJECT_MPEG4_VISUAL, STREAM_TYPE_VISUAL, &stream.codec_config),
            Codec::Mpeg2 => descriptors(out, OBJECT_MPEG2_MAIN, STREAM_TYPE_VISUAL, &stream.codec_config),
            // versions 0 and 1 have their settings in the pictures
            Codec::Ffv1 if !stream.codec_config.is_empty() => {
                write_box(out, *b"glbl", |out| out.extend_from_slice(&stream.codec_config));
            }
            Codec::Mjpeg | Codec::Ffv1 => {}
        }
        out.extend_from_slice(extras);
    });
}

fn delay_of(packet: &EncodedPacket) -> io::Result<u32> {
    u32::try_from(packet.pts - packet.dts).map_err(|_| io::ErrorKind::InvalidInput.into())
}

impl<W: Write + Seek> Mp4Muxer<W> {
    pub(super) fn new(
        mut writer: W,
        stream: &VideoStream,
        sound: Option<&SoundStream>,
        user_data: Vec<u8>,
        expected_pictures: Option<u32>,
    ) -> io::Result<Self> {
        let mut head = Vec::new();
        write_box(&mut head, *b"ftyp", |out| out.extend_from_slice(FTYP));
        let length_of_user_data = u32::try_from(user_data.len()).unwrap_or(u32::MAX);
        let room = expected_pictures.map_or(0, |pictures| {
            room_for(pictures, stream, sound).saturating_add(length_of_user_data)
        });
        if room > 0 {
            head.extend_from_slice(&room.to_be_bytes());
            head.extend_from_slice(b"free");
            writer.write_all(&head)?;
            head.clear();
            io::copy(
                &mut io::repeat(0).take(u64::from(room) - BOX_HEADER as u64),
                &mut writer,
            )?;
        }
        let before = head.len();
        head.extend_from_slice(&1_u32.to_be_bytes());
        head.extend_from_slice(b"mdat");
        head.extend_from_slice(&[0; 8]);
        let head_of_data = (head.len() - before) as u64;
        writer.write_all(&head)?;
        Ok(Self {
            writer,
            stream: stream.clone(),
            samples: Vec::new(),
            sound: sound.cloned().map(SoundTrack::new),
            user_data,
            position: Self::mdat_start(room) + head_of_data,
            room,
        })
    }

    fn mdat_start(room: u32) -> u64 {
        (BOX_HEADER + FTYP.len()) as u64 + u64::from(room)
    }

    /// Bytes that stay free when a movie box of this size takes the room, `None` when it does not fit. What stays has to
    /// be a box again.
    fn left_of_room(&self, movie: usize) -> Option<u32> {
        let left = self.room.checked_sub(u32::try_from(movie).ok()?)?;
        (left == 0 || left as usize >= BOX_HEADER).then_some(left)
    }

    pub(super) fn write(&mut self, packet: &EncodedPacket) -> io::Result<()> {
        self.writer.write_all(&packet.data)?;
        self.samples.push(Sample {
            offset: self.position,
            size: u32::try_from(packet.data.len()).map_err(|_| io::ErrorKind::InvalidInput)?,
            key: packet.key,
            delay: delay_of(packet)?,
        });
        self.position += packet.data.len() as u64;
        Ok(())
    }

    /// A packet of sound with so many samples of each channel.
    pub(super) fn write_sound(&mut self, data: &[u8], samples: u32) -> io::Result<()> {
        let track = self.sound.as_mut().ok_or(io::ErrorKind::InvalidInput)?;
        self.writer.write_all(data)?;
        track.add(self.position, data.len(), samples)?;
        self.position += data.len() as u64;
        Ok(())
    }

    pub(super) fn finish(mut self) -> io::Result<W> {
        let first_delay = self.samples.first().map_or(0, |sample| sample.delay);
        let wide = self.position > u64::from(u32::MAX);
        let mut moov = Vec::new();
        let sound = self.sound.as_ref();
        movie(
            &mut moov,
            &self.stream,
            &self.samples,
            first_delay,
            wide,
            sound,
            |moov| {
                moov.extend_from_slice(&self.user_data);
            },
        );
        if let Some(left) = self.left_of_room(moov.len()) {
            if left > 0 {
                moov.extend_from_slice(&left.to_be_bytes());
                moov.extend_from_slice(b"free");
            }
            self.writer.seek(SeekFrom::Start((BOX_HEADER + FTYP.len()) as u64))?;
        }
        self.writer.write_all(&moov)?;
        let mdat_start = Self::mdat_start(self.room);
        self.writer.seek(SeekFrom::Start(mdat_start + 8))?;
        self.writer.write_all(&(self.position - mdat_start).to_be_bytes())?;
        self.writer.seek(SeekFrom::End(0))?;
        self.writer.flush()?;
        Ok(self.writer)
    }
}

/// The movie box. Without samples it is the one for fragments, and `extend` adds what announces them.
fn movie(
    out: &mut Vec<u8>,
    stream: &VideoStream,
    samples: &[Sample],
    first_delay: u32,
    wide: bool,
    sound: Option<&SoundTrack>,
    extend: impl FnOnce(&mut Vec<u8>),
) {
    let timescale = stream.frame_duration.denominator;
    let delta = stream.frame_duration.numerator;
    let count = samples.len() as u32;
    let duration = u64::from(count) * u64::from(delta);
    write_box(out, *b"moov", |moov| {
        full_box(moov, *b"mvhd", 0, |out| {
            let sound_duration = sound.map_or(0, |sound| sound.duration(timescale));
            put32(
                out,
                &[0, 0, timescale, sound_duration.max(duration as u32), FIXED_16_16],
            );
            out.extend_from_slice(&0x0100_u16.to_be_bytes());
            out.extend_from_slice(&[0; 10]);
            put32(out, &MATRIX);
            out.extend_from_slice(&[0; 24]);
            put32(out, &[if sound.is_some() { SOUND_TRACK_ID } else { TRACK_ID } + 1]);
        });
        write_box(moov, *b"trak", |trak| {
            full_box(trak, *b"tkhd", TRACK_ENABLED_IN_MOVIE, |out| {
                put32(out, &[0, 0, TRACK_ID, 0, duration as u32, 0, 0, 0]);
                out.extend_from_slice(&[0; 4]);
                put32(out, &MATRIX);
                put32(out, &[stream.width << 16, stream.height << 16]);
            });
            // decoding begins at zero, so that the picture shown first comes late by its delay
            if first_delay > 0 {
                write_box(trak, *b"edts", |edts| {
                    full_box(edts, *b"elst", 0, |out| {
                        put32(out, &[1, duration as u32, first_delay * delta, NORMAL_SPEED]);
                    });
                });
            }
            write_box(trak, *b"mdia", |mdia| {
                full_box(mdia, *b"mdhd", 0, |out| {
                    put32(out, &[0, 0, timescale, duration as u32]);
                    out.extend_from_slice(&LANGUAGE_UNDETERMINED.to_be_bytes());
                    out.extend_from_slice(&[0; 2]);
                });
                full_box(mdia, *b"hdlr", 0, |out| {
                    put32(out, &[0]);
                    out.extend_from_slice(b"vide");
                    out.extend_from_slice(&[0; 12]);
                    out.extend_from_slice(b"VideoHandler\0");
                });
                write_box(mdia, *b"minf", |minf| {
                    full_box(minf, *b"vmhd", 1, |out| out.extend_from_slice(&[0; 8]));
                    data_reference(minf);
                    write_box(minf, *b"stbl", |stbl| sample_tables(stbl, stream, samples, wide));
                });
            });
        });
        if let Some(sound) = sound {
            sound.write(moov, timescale, wide);
        }
        extend(moov);
    });
}

/// Says that the samples are in this file.
fn data_reference(minf: &mut Vec<u8>) {
    write_box(minf, *b"dinf", |dinf| {
        full_box(dinf, *b"dref", 0, |out| {
            put32(out, &[1]);
            full_box(out, *b"url ", 1, |_| {});
        });
    });
}

fn sample_tables(stbl: &mut Vec<u8>, stream: &VideoStream, samples: &[Sample], wide: bool) {
    let delta = stream.frame_duration.numerator;
    let count = samples.len() as u32;
    full_box(stbl, *b"stsd", 0, |out| {
        put32(out, &[1]);
        sample_entry(out, stream, &[]);
    });
    full_box(stbl, *b"stts", 0, |out| {
        if samples.is_empty() {
            put32(out, &[0]);
        } else {
            put32(out, &[1, count, delta]);
        }
    });
    if samples.iter().any(|sample| sample.delay > 0) {
        full_box(stbl, *b"ctts", 0, |out| {
            let runs = samples.chunk_by(|a, b| a.delay == b.delay);
            put32(out, &[runs.clone().count() as u32]);
            runs.for_each(|run| put32(out, &[run.len() as u32, run[0].delay * delta]));
        });
    }
    let keys: Vec<u32> = samples
        .iter()
        .enumerate()
        .filter(|(_, sample)| sample.key)
        .map(|(index, _)| index as u32 + 1)
        .collect();
    if keys.len() != samples.len() {
        full_box(stbl, *b"stss", 0, |out| {
            put32(out, &[keys.len() as u32]);
            put32(out, &keys);
        });
    }
    let places_and_sizes: Vec<_> = samples.iter().map(|sample| (sample.offset, sample.size)).collect();
    places(stbl, &places_and_sizes, wide);
}

/// Where the samples are, each in a chunk of its own, and their sizes.
fn places(stbl: &mut Vec<u8>, samples: &[(u64, u32)], wide: bool) {
    let count = samples.len() as u32;
    full_box(stbl, *b"stsc", 0, |out| {
        if samples.is_empty() {
            put32(out, &[0]);
        } else {
            put32(out, &[1, 1, 1, 1]);
        }
    });
    full_box(stbl, *b"stsz", 0, |out| {
        put32(out, &[0, count]);
        for &(_, size) in samples {
            put32(out, &[size]);
        }
    });
    if wide {
        full_box(stbl, *b"co64", 0, |out| {
            put32(out, &[count]);
            for (offset, _) in samples {
                out.extend_from_slice(&offset.to_be_bytes());
            }
        });
    } else {
        full_box(stbl, *b"stco", 0, |out| {
            put32(out, &[count]);
            for &(offset, _) in samples {
                put32(out, &[offset as u32]);
            }
        });
    }
}

#[cfg(test)]
mod tests;
