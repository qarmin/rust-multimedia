//! A single video track without an index, and a new MP4 file around it.

use std::ops::Range;

use super::{
    assembly::{MediaData, NewTrack, Placed, assemble, put, write_box, write_full_box},
    boxes::{Boxes, FourCc, kind},
    sample_entry::FIELDS,
    writer::fields_of,
};
use crate::{
    containers::{
        Demuxer,
        rewrite::{Changes, Choice, Choose, Rewrite, Sink},
    },
    error::{Error, Result},
    media::{MediaInfo, Packet, TimeBase, Track, TrackKind, VideoTrack},
};

const TRACK: u32 = 1;
const FIXED_ONE: u32 = 1 << 16;
const FIXED_ONE_OF_MATRIX: u32 = 1 << 30;
/// Undetermined language, three letters of five bits.
const LANGUAGE: u32 = 0x55C4 << 16;
const RESOLUTION: u32 = 72 << 16;
const COLOUR_DEPTH: u16 = 24;

/// How the new file names the codec.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SampleEntry {
    #[cfg(any(feature = "h264", feature = "hevc"))]
    H264,
    #[cfg(any(feature = "h264", feature = "hevc"))]
    Hevc,
    #[cfg(any(feature = "dnxhd", feature = "mjpeg", feature = "prores"))]
    Prores422,
    #[cfg(any(feature = "dnxhd", feature = "mjpeg", feature = "prores"))]
    Prores4444,
    #[cfg(any(feature = "dnxhd", feature = "mjpeg", feature = "prores"))]
    Jpeg,
    #[cfg(feature = "dnxhd")]
    Dnxhd,
    #[cfg(feature = "dnxhd")]
    Dnxhr,
}

impl SampleEntry {
    const fn name(self) -> FourCc {
        match self {
            #[cfg(any(feature = "h264", feature = "hevc"))]
            Self::H264 => *b"avc1",
            #[cfg(any(feature = "h264", feature = "hevc"))]
            Self::Hevc => *b"hvc1",
            #[cfg(any(feature = "dnxhd", feature = "mjpeg", feature = "prores"))]
            Self::Prores422 => *b"apcn",
            #[cfg(any(feature = "dnxhd", feature = "mjpeg", feature = "prores"))]
            Self::Prores4444 => *b"ap4h",
            #[cfg(any(feature = "dnxhd", feature = "mjpeg", feature = "prores"))]
            Self::Jpeg => *b"jpeg",
            #[cfg(feature = "dnxhd")]
            Self::Dnxhd => *b"AVdn",
            #[cfg(feature = "dnxhd")]
            Self::Dnxhr => *b"AVdh",
        }
    }

    /// The box with the settings of the codec, for those that do not repeat them in every picture.
    #[cfg_attr(
        not(any(feature = "dnxhd", feature = "mjpeg", feature = "prores")),
        expect(clippy::unnecessary_wraps, reason = "the other codecs have none")
    )]
    const fn record(self) -> Option<FourCc> {
        match self {
            #[cfg(any(feature = "h264", feature = "hevc"))]
            Self::H264 => Some(*b"avcC"),
            #[cfg(any(feature = "h264", feature = "hevc"))]
            Self::Hevc => Some(*b"hvcC"),
            #[cfg(any(feature = "dnxhd", feature = "mjpeg", feature = "prores"))]
            Self::Prores422 | Self::Prores4444 | Self::Jpeg => None,
            #[cfg(feature = "dnxhd")]
            Self::Dnxhd | Self::Dnxhr => None,
        }
    }
}

/// A picture found in the file.
#[derive(Debug, Clone)]
pub(crate) struct BareSample {
    pub(crate) range: Range<usize>,
    pub(crate) key: bool,
    /// Place in the order of display, counted from zero.
    pub(crate) rank: Option<u32>,
}

#[derive(Clone)]
pub(crate) struct BareDemuxer<'a> {
    data: &'a [u8],
    info: MediaInfo,
    video: VideoTrack,
    entry: SampleEntry,
    config: Vec<u8>,
    /// Duration of one picture.
    frame_time: TimeBase,
    samples: Vec<BareSample>,
    next: usize,
}

impl<'a> BareDemuxer<'a> {
    pub(crate) fn new(
        data: &'a [u8],
        video: VideoTrack,
        entry: SampleEntry,
        config: Vec<u8>,
        frame_time: TimeBase,
        samples: Vec<BareSample>,
    ) -> Self {
        let track = Track {
            id: TRACK,
            kind: TrackKind::Video(video),
            time_base: TimeBase::new(1, frame_time.denominator),
            duration: None,
            packet_count: Some(samples.len() as u64),
            byte_count: None,
            nominal_frame_rate: None,
            codec_config: config.clone(),
        };
        Self {
            data,
            info: MediaInfo {
                duration: None,
                tracks: vec![track],
            },
            video,
            entry,
            config,
            frame_time,
            samples,
            next: 0,
        }
    }

    #[cfg(any(feature = "h264", feature = "hevc"))]
    pub(crate) fn track(&self) -> Option<&Track> {
        self.info.tracks.first()
    }

    #[cfg(any(feature = "h264", feature = "hevc"))]
    pub(crate) fn samples_mut(&mut self) -> &mut [BareSample] {
        &mut self.samples
    }

    pub(crate) fn packet(&self, index: usize) -> Option<Packet<'a>> {
        let sample = self.samples.get(index)?;
        let ticks = |place: u32| i64::from(place) * i64::from(self.frame_time.numerator);
        Some(Packet {
            track: TRACK,
            offset: sample.range.start as u64,
            pts: sample.rank.map(ticks),
            dts: Some(ticks(index as u32)),
            key: sample.key,
            new_config: None,
            data: self.data.get(sample.range.clone())?.into(),
        })
    }

    fn trak(&self) -> Result<Vec<u8>> {
        let size = |side: u32| {
            u16::try_from(side).map_err(|_| Error::LimitExceeded {
                what: "size of a picture in MP4",
                limit: u64::from(u16::MAX),
            })
        };
        let (width, height) = (size(self.video.width)?, size(self.video.height)?);
        let mut out = Vec::new();
        write_box(&mut out, kind::TRAK, |out| {
            write_box(out, kind::TKHD, |out| {
                // enabled and part of the presentation
                put_all(out, &[3, 0, 0, TRACK, 0, 0, 0, 0, 0, 0]);
                put_matrix(out);
                put(out, u32::from(width) << 16);
                put(out, u32::from(height) << 16);
            });
            write_box(out, kind::MDIA, |out| {
                write_full_box(out, kind::MDHD, 0, |out| {
                    put_all(out, &[0, 0, self.frame_time.denominator, 0, LANGUAGE]);
                });
                write_full_box(out, kind::HDLR, 0, |out| {
                    out.extend_from_slice(b"\0\0\0\0vide\0\0\0\0\0\0\0\0\0\0\0\0\0");
                });
                write_box(out, kind::MINF, |out| {
                    write_box(out, *b"vmhd", |out| {
                        out.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]);
                    });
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
                            self.write_sample_entry(out, width, height);
                        });
                    });
                });
            });
        });
        Ok(out)
    }

    fn write_sample_entry(&self, out: &mut Vec<u8>, width: u16, height: u16) {
        write_box(out, self.entry.name(), |out| {
            // reserved, then the number of the data reference
            out.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1]);
            out.extend_from_slice(&[0; 16]);
            out.extend(width.to_be_bytes());
            out.extend(height.to_be_bytes());
            put(out, RESOLUTION);
            put(out, RESOLUTION);
            put(out, 0);
            // pictures in one sample
            out.extend(1_u16.to_be_bytes());
            out.extend_from_slice(&[0; 32]);
            out.extend(COLOUR_DEPTH.to_be_bytes());
            out.extend(u16::MAX.to_be_bytes());
            if let Some(record) = self.entry.record() {
                write_box(out, record, |out| out.extend_from_slice(&self.config));
            }
            if let Some(scanning) = self.video.scanning {
                write_box(out, FIELDS, |out| out.extend(fields_of(scanning)));
            }
        });
    }

    fn mvhd(&self) -> Vec<u8> {
        let mut out = Vec::new();
        write_full_box(&mut out, kind::MVHD, 0, |out| {
            put_all(out, &[0, 0, self.frame_time.denominator, 0, FIXED_ONE]);
            // full volume
            out.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            put_matrix(out);
            out.extend_from_slice(&[0; 24]);
            put(out, TRACK + 1);
        });
        out
    }
}

fn put_all(out: &mut Vec<u8>, values: &[u32]) {
    for &value in values {
        put(out, value);
    }
}

fn put_matrix(out: &mut Vec<u8>) {
    put_all(out, &[FIXED_ONE, 0, 0, 0, FIXED_ONE, 0, 0, 0, FIXED_ONE_OF_MATRIX]);
}

impl<'a> Demuxer<'a> for BareDemuxer<'a> {
    fn boxed_clone(&self) -> Box<dyn Demuxer<'a> + Send + 'a> {
        Box::new(self.clone())
    }

    fn info(&self) -> &MediaInfo {
        &self.info
    }

    fn structure_errors(&self) -> &[Error] {
        &[]
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'a>>> {
        let packet = self.packet(self.next);
        self.next += 1;
        Ok(packet)
    }

    fn rewind(&mut self) {
        self.next = 0;
    }

    fn seek(&mut self, _track: u32, pts: i64) -> Result<()> {
        let is_before = |index: &usize| {
            let packet = self.packet(*index);
            packet.is_some_and(|packet| packet.key && packet.pts.is_some_and(|time| time <= pts))
        };
        self.next = (0..self.samples.len()).rev().find(is_before).unwrap_or(0);
        Ok(())
    }
}

impl<'a> Rewrite<'a> for BareDemuxer<'a> {
    fn rewrite(&mut self, choose: &mut Choose<'_>, _changes: &Changes, sink: &mut Sink<'_, 'a>) -> Result<()> {
        let mut media = MediaData::new(self.data);
        let mut chosen = Vec::new();
        for index in 0..self.samples.len() {
            let Some(packet) = self.packet(index) else { continue };
            let Choice::Keep(kept) = choose(&packet) else { continue };
            let start = packet.offset as usize;
            let (position, starts_chunk) = media.place(0);
            media.output.copy(start..start + packet.data.len());
            chosen.push((packet.pts, kept.key, position, packet.data.len() as u32, starts_chunk));
        }
        // Pictures left out leave no gap: nothing else in the new file has to stay in step with them.
        let mut shown: Vec<_> = (0..chosen.len()).collect();
        shown.sort_by_key(|&place| chosen.get(place).map(|(pts, ..)| pts.unwrap_or(i64::MAX)));
        let mut ranks = vec![0_i64; chosen.len()];
        for (rank, place) in (0..).zip(shown) {
            if let Some(slot) = ranks.get_mut(place) {
                *slot = rank;
            }
        }
        let delay = (0..).zip(&ranks).map(|(place, rank)| place - rank).max().unwrap_or(0);
        let step = i64::from(self.frame_time.numerator);
        let samples: Vec<_> = (0..)
            .zip(chosen.into_iter().zip(ranks))
            .map(|(place, ((_, key, position, size, starts_chunk), rank))| Placed {
                position,
                size,
                dts: place * step,
                composition: i32::try_from((rank - place + delay) * step).unwrap_or(0),
                key,
                description: 1,
                starts_chunk,
            })
            .collect();
        let end = samples.len() as i64 * step;
        let (trak, mvhd) = (self.trak()?, self.mvhd());
        let mut boxes = [&trak, &mvhd]
            .into_iter()
            .filter_map(|bytes| Boxes::new(bytes, 0).next()?.ok());
        let (Some(trak), Some(mvhd)) = (boxes.next(), boxes.next()) else {
            return Err(Error::Malformed {
                what: "header of the new file",
                offset: 0,
            });
        };
        let track = NewTrack {
            trak,
            described: None,
            samples,
            media_scale: self.frame_time.denominator,
            shift: -delay * step,
            end: Some(end),
            packing: None,
            limit: None,
        };
        let scale = self.frame_time.denominator;
        sink(assemble(self.data, None, &mvhd, scale, &[track], &[], media.output))
    }
}
