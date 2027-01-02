//! The sound that goes with a video without an index.

use std::ops::Range;

use super::{
    super::{
        matrix::{matrix, put_all},
        tables::SoundPacking,
    },
    LANGUAGE,
};
use crate::{
    containers::mp4::{
        assembly::{NewTrack, Placed, put, write_box, write_full_box},
        boxes::{Mp4Box, kind},
        stream::{AAC, MPEG1, MPEG2, write_stream},
    },
    media::{Orientation, Packet, TimeBase, Track, TrackKind},
};

/// How the new file describes the sound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SoundEntry {
    Aac(Vec<u8>),
    Mpeg,
    /// With the content of `dac3`.
    Ac3([u8; 3]),
    /// With the content of `dec3`.
    Eac3([u8; 5]),
    Amr {
        is_wide: bool,
    },
    /// Numbers without compression, those of one byte without a sign.
    Pcm {
        bytes: u16,
        is_big_endian: bool,
    },
    /// The laws of ITU-T G.711.
    Law {
        is_a: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SoundSample {
    pub(crate) range: Range<usize>,
    /// In samples of a single channel, as its duration.
    pub(crate) time: i64,
    pub(crate) duration: u32,
}

#[derive(Debug, Clone)]
pub(crate) struct BareSound {
    pub(crate) kind: TrackKind,
    pub(crate) entry: SoundEntry,
    pub(crate) rate: u32,
    pub(crate) channels: u16,
    pub(crate) samples: Vec<SoundSample>,
    /// Of the encoder, which is not to be heard.
    pub(crate) delay: u32,
}

impl BareSound {
    pub(super) fn track(&self, id: u32) -> Track {
        Track {
            id,
            kind: self.kind.clone(),
            time_base: TimeBase::new(1, self.rate),
            duration: None,
            packet_count: Some(self.samples.len() as u64),
            byte_count: None,
            nominal_frame_rate: None,
            codec_config: match &self.entry {
                SoundEntry::Aac(config) => config.clone(),
                _ => Vec::new(),
            },
        }
    }

    pub(super) fn packet<'a>(&self, index: usize, track: u32, data: &'a [u8]) -> Option<Packet<'a>> {
        let sample = self.samples.get(index)?;
        Some(Packet {
            track,
            offset: sample.range.start as u64,
            pts: Some(sample.time),
            dts: Some(sample.time),
            key: true,
            new_config: None,
            data: data.get(sample.range.clone())?.into(),
        })
    }

    pub(super) fn packing(&self) -> Option<SoundPacking> {
        let bytes = match self.entry {
            SoundEntry::Pcm { bytes, .. } => bytes,
            SoundEntry::Law { .. } => 1,
            _ => return None,
        };
        Some(SoundPacking {
            samples_per_packet: 1,
            bytes_per_packet: u32::from(bytes) * u32::from(self.channels),
        })
    }

    pub(super) fn new_track<'t>(&self, trak: Mp4Box<'t>, samples: Vec<Placed>) -> NewTrack<'t> {
        NewTrack {
            trak,
            described: None,
            samples,
            media_scale: self.rate,
            shift: -i64::from(self.delay),
            end: self
                .samples
                .last()
                .map(|last| last.time.saturating_add(last.duration.into())),
            packing: self.packing(),
            limit: None,
        }
    }

    /// A track without samples.
    pub(super) fn trak(&self, number: u32) -> Vec<u8> {
        const FULL_VOLUME: u32 = 0x0100 << 16;
        let mut out = Vec::new();
        write_box(&mut out, kind::TRAK, |out| {
            write_box(out, kind::TKHD, |out| {
                // enabled and part of the presentation
                put_all(out, &[3, 0, 0, number, 0, 0, 0, 0, 0, FULL_VOLUME]);
                put_all(out, &matrix(Orientation::UPRIGHT));
                put_all(out, &[0, 0]);
            });
            write_box(out, kind::MDIA, |out| {
                write_full_box(out, kind::MDHD, 0, |out| put_all(out, &[0, 0, self.rate, 0, LANGUAGE]));
                write_full_box(out, kind::HDLR, 0, |out| {
                    out.extend_from_slice(b"\0\0\0\0soun\0\0\0\0\0\0\0\0\0\0\0\0\0");
                });
                write_box(out, kind::MINF, |out| {
                    write_full_box(out, *b"smhd", 0, |out| put(out, 0));
                    write_box(out, *b"dinf", |out| {
                        write_full_box(out, *b"dref", 0, |out| {
                            put(out, 1);
                            // the data is in this file
                            write_box(out, *b"url ", |out| put(out, 1));
                        });
                    });
                    write_box(out, kind::STBL, |out| {
                        write_full_box(out, kind::STSD, 0, |out| {
                            put(out, 1);
                            self.write_entry(out);
                        });
                    });
                });
            });
        });
        out
    }

    fn write_entry(&self, out: &mut Vec<u8>) {
        const BITS: u16 = 16;
        const BYTE: u16 = 8;
        const LOWEST_MPEG1_RATE: u32 = 32_000;
        let (name, bits) = match self.entry {
            SoundEntry::Aac(_) | SoundEntry::Mpeg => (*b"mp4a", BITS),
            SoundEntry::Ac3(_) => (*b"ac-3", BITS),
            SoundEntry::Eac3(_) => (*b"ec-3", BITS),
            SoundEntry::Amr { is_wide: false } => (*b"samr", BITS),
            SoundEntry::Amr { is_wide: true } => (*b"sawb", BITS),
            SoundEntry::Law { is_a: true } => (*b"alaw", BITS),
            SoundEntry::Law { is_a: false } => (*b"ulaw", BITS),
            SoundEntry::Pcm { bytes: 1, .. } => (*b"raw ", BYTE),
            SoundEntry::Pcm { bytes: 3, .. } => (*b"in24", BITS),
            SoundEntry::Pcm {
                is_big_endian: true, ..
            } => (*b"twos", BITS),
            SoundEntry::Pcm { .. } => (*b"sowt", BITS),
        };
        write_box(out, name, |out| {
            // reserved, then the number of the data reference
            out.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1]);
            let version = u8::from(matches!(self.entry, SoundEntry::Pcm { .. } | SoundEntry::Law { .. }));
            out.extend_from_slice(&[0, version, 0, 0, 0, 0, 0, 0]);
            out.extend(self.channels.to_be_bytes());
            out.extend(bits.to_be_bytes());
            put(out, 0);
            // higher rates have no place here, decoders go by the settings
            put(out, u16::try_from(self.rate).map_or(0, |rate| u32::from(rate) << 16));
            match &self.entry {
                SoundEntry::Aac(config) => write_stream(out, AAC, config),
                SoundEntry::Mpeg => {
                    let is_first = self.rate >= LOWEST_MPEG1_RATE;
                    write_stream(out, if is_first { MPEG1 } else { MPEG2 }, &[]);
                }
                SoundEntry::Ac3(content) => write_box(out, *b"dac3", |out| out.extend_from_slice(content)),
                SoundEntry::Eac3(content) => write_box(out, *b"dec3", |out| out.extend_from_slice(content)),
                SoundEntry::Amr { .. } => write_box(out, *b"damr", |out| {
                    // no maker, all modes in use, one frame in each sample
                    out.extend_from_slice(&[0, 0, 0, 0, 0, 0x81, 0xFF, 0, 1]);
                }),
                SoundEntry::Law { .. } => self.write_layout(out, 1, true),
                &SoundEntry::Pcm { bytes, is_big_endian } => self.write_layout(out, u32::from(bytes), is_big_endian),
            }
        });
    }

    /// The fields that version 1 of the description of `QuickTime` adds.
    fn write_layout(&self, out: &mut Vec<u8>, bytes: u32, is_big_endian: bool) {
        put_all(out, &[1, bytes, bytes * u32::from(self.channels), bytes]);
        if bytes > 2 && !is_big_endian {
            write_box(out, *b"wave", |out| {
                write_box(out, *b"enda", |out| out.extend(1_u16.to_be_bytes()));
            });
        }
    }
}
