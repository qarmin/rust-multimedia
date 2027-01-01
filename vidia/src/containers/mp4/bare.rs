//! A video track without an index and the sound that goes with it, and a new MP4 file around them.

mod sound;

use std::ops::Range;

pub(crate) use sound::{BareSound, SoundEntry, SoundSample};

#[cfg(feature = "h263")]
use super::stream::{MPEG4_VIDEO, write_stream};
use super::{
    assembly::{MediaData, NewTrack, Placed, assemble, put, write_box, write_full_box},
    boxes::{Boxes, FourCc, kind},
    light,
    matrix::{ONE, matrix, put_all},
    sample_entry::FIELDS,
    writer::{fields_of, write_color, write_shape},
};
#[cfg(feature = "h263")]
use crate::containers::h263::settings_of_h263;
use crate::{
    containers::{
        Demuxer,
        rewrite::{Changes, Choice, Choose, Rewrite, Sink},
    },
    error::{Error, Result},
    media::{ColorInfo, MediaInfo, Orientation, Packet, PixelAspect, TimeBase, Track, TrackKind, VideoTrack},
};

const TRACK: u32 = 1;
const SOUND: u32 = 2;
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
    #[cfg(feature = "h263")]
    Mpeg4,
    #[cfg(feature = "h263")]
    H263,
    #[cfg(feature = "av1")]
    Av1,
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
            #[cfg(feature = "h263")]
            Self::Mpeg4 => *b"mp4v",
            #[cfg(feature = "h263")]
            Self::H263 => *b"s263",
            #[cfg(feature = "av1")]
            Self::Av1 => *b"av01",
        }
    }

    /// The box with the settings of the codec, for those that do not repeat them in every picture.
    #[cfg_attr(
        not(any(feature = "dnxhd", feature = "mjpeg", feature = "prores", feature = "h263")),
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
            // written by themselves
            #[cfg(feature = "h263")]
            Self::Mpeg4 | Self::H263 => None,
            #[cfg(feature = "av1")]
            Self::Av1 => Some(*b"av1C"),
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
    sound: Option<BareSound>,
    /// When the pictures follow each other, where that is not even.
    times: Option<Vec<i64>>,
    /// Samples of both tracks in the order of the file.
    order: Vec<Place>,
    next: usize,
}

#[derive(Debug, Clone, Copy)]
enum Place {
    Picture(usize),
    Sound(usize),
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
            order: (0..samples.len()).map(Place::Picture).collect(),
            samples,
            sound: None,
            times: None,
            next: 0,
        }
    }

    pub(crate) fn pictures(&self) -> impl Iterator<Item = &Range<usize>> {
        self.samples.iter().map(|sample| &sample.range)
    }

    pub(crate) const fn frame_time(&self) -> TimeBase {
        self.frame_time
    }

    /// Before the sound is added.
    pub(crate) fn set_frame_time(&mut self, frame_time: TimeBase) {
        self.frame_time = frame_time;
        for track in &mut self.info.tracks {
            track.time_base = TimeBase::new(1, frame_time.denominator);
        }
    }

    pub(crate) const fn video(&self) -> VideoTrack {
        self.video
    }

    pub(crate) fn set_video(&mut self, video: VideoTrack) {
        self.video = video;
        if let Some(track) = self.info.tracks.first_mut() {
            track.kind = TrackKind::Video(video);
        }
    }

    /// Puts the sound between the pictures, which have a new rate then, or times in samples of the sound.
    pub(crate) fn add_sound(&mut self, sound: BareSound, frame_time: TimeBase, times: Option<Vec<i64>>) {
        self.frame_time = if times.is_some() {
            TimeBase::new(1, sound.rate)
        } else {
            frame_time
        };
        self.times = times;
        for track in &mut self.info.tracks {
            track.time_base = TimeBase::new(1, self.frame_time.denominator);
        }
        self.info.tracks.push(sound.track(SOUND));
        let pictures = self.pictures().enumerate();
        let pictures = pictures.map(|(index, range)| (range.start, Place::Picture(index)));
        let samples = sound.samples.iter().enumerate();
        let samples = samples.map(|(index, sample)| (sample.range.start, Place::Sound(index)));
        let mut order: Vec<_> = pictures.chain(samples).collect();
        order.sort_by_key(|&(start, _)| start);
        self.order = order.into_iter().map(|(_, place)| place).collect();
        self.sound = Some(sound);
    }

    fn sound_packet(&self, index: usize) -> Option<Packet<'a>> {
        let sound = self.sound.as_ref()?;
        sound.packet(index, SOUND, self.data)
    }

    fn at(&self, place: Place) -> Option<Packet<'a>> {
        match place {
            Place::Picture(index) => self.packet(index),
            Place::Sound(index) => self.sound_packet(index),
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
        let ticks = |place: u32| self.ticks(place as usize);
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

    /// When the picture at this place in the order of decoding or display has its turn.
    fn ticks(&self, place: usize) -> i64 {
        let step = i64::from(self.frame_time.numerator);
        let Some(times) = &self.times else {
            return i64::try_from(place).unwrap_or(i64::MAX).saturating_mul(step);
        };
        times.get(place).or(times.last()).copied().unwrap_or(0)
    }

    fn trak(&self) -> Result<Vec<u8>> {
        let size = |side: u32| {
            u16::try_from(side).map_err(|_| Error::LimitExceeded {
                what: "size of a picture in MP4",
                limit: u64::from(u16::MAX),
            })
        };
        let (width, height) = (size(self.video.width)?, size(self.video.height)?);
        let shape = self.video.pixel_aspect.unwrap_or(PixelAspect::SQUARE);
        let on_screen = shape.on_screen((width.into(), height.into()));
        let mut out = Vec::new();
        write_box(&mut out, kind::TRAK, |out| {
            write_box(out, kind::TKHD, |out| {
                // enabled and part of the presentation
                put_all(out, &[3, 0, 0, TRACK, 0, 0, 0, 0, 0, 0]);
                put_all(out, &matrix(self.video.orientation));
                put_all(out, &[on_screen.0 << 16, on_screen.1 << 16]);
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
            #[cfg(feature = "h263")]
            match self.entry {
                SampleEntry::Mpeg4 => write_stream(out, MPEG4_VIDEO, &self.config),
                SampleEntry::H263 => write_box(out, *b"d263", |out| {
                    out.extend(settings_of_h263((width.into(), height.into())));
                }),
                _ => {}
            }
            if let Some(scanning) = self.video.scanning {
                write_box(out, FIELDS, |out| out.extend(fields_of(scanning)));
            }
            if self.video.color != ColorInfo::default() {
                write_color(out, self.video.color);
            }
            light::write(out, self.video.hdr, Some(&self.entry.name()));
            write_shape(out, self.video.pixel_aspect.unwrap_or(PixelAspect::SQUARE));
        });
    }

    fn mvhd(&self) -> Vec<u8> {
        let mut out = Vec::new();
        write_full_box(&mut out, kind::MVHD, 0, |out| {
            put_all(out, &[0, 0, self.frame_time.denominator, 0, ONE]);
            // full volume
            out.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            put_all(out, &matrix(Orientation::UPRIGHT));
            out.extend_from_slice(&[0; 24]);
            put(out, SOUND + 1);
        });
        out
    }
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
        let packet = self.order.get(self.next).and_then(|&place| self.at(place));
        self.next += 1;
        Ok(packet)
    }

    fn rewind(&mut self) {
        self.next = 0;
    }

    fn seek(&mut self, _track: u32, pts: i64) -> Result<()> {
        let is_before = |place: &Place| {
            matches!(place, Place::Picture(index) if self
                .packet(*index)
                .is_some_and(|packet| packet.key && packet.pts.is_some_and(|time| time <= pts)))
        };
        self.next = self.order.iter().rposition(is_before).unwrap_or(0);
        Ok(())
    }
}

impl<'a> Rewrite<'a> for BareDemuxer<'a> {
    fn rewrite(&mut self, choose: &mut Choose<'_>, _changes: &Changes, sink: &mut Sink<'_, 'a>) -> Result<()> {
        let mut media = MediaData::new(self.data);
        let mut pictures = Vec::new();
        let mut sounds = Vec::new();
        for &place in &self.order {
            let Some(packet) = self.at(place) else { continue };
            let Choice::Keep(kept) = choose(&packet) else { continue };
            let start = packet.offset as usize;
            let (position, starts_chunk) = media.place(packet.track as usize);
            media.output.copy(start..start + packet.data.len());
            let mut placed = Placed {
                position,
                size: packet.data.len() as u32,
                dts: packet.dts.unwrap_or(0),
                composition: 0,
                key: kept.key,
                description: 1,
                starts_chunk,
            };
            match place {
                Place::Picture(index) => pictures.push((index, placed)),
                Place::Sound(_) => {
                    // a run of single values is a chunk of its own
                    placed.starts_chunk |= self.sound.as_ref().is_some_and(|sound| sound.packing().is_some());
                    sounds.push(placed);
                }
            }
        }
        let (samples, delay) = self.timed(pictures);
        // the last one lasts as long as the one before it
        let steps = samples.iter().rev().map(|sample| sample.dts).take(2);
        let steps: Vec<_> = steps.collect();
        let end = match steps[..] {
            [last, before] => last + (last - before).max(1),
            _ => i64::from(self.frame_time.numerator).max(1),
        };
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
            shift: -delay,
            end: Some(end),
            packing: None,
            limit: None,
        };
        let mut tracks = vec![track];
        let sound_trak = self.sound.as_ref().map(|sound| sound.trak(SOUND));
        let sound_trak = sound_trak.as_ref().and_then(|trak| Boxes::new(trak, 0).next()?.ok());
        tracks.extend(
            self.sound
                .as_ref()
                .zip(sound_trak)
                .map(|(sound, trak)| sound.new_track(trak, sounds)),
        );
        let scale = self.frame_time.denominator;
        sink(assemble(self.data, None, &mvhd, scale, &tracks, &[], media.output))
    }
}

impl BareDemuxer<'_> {
    /// Times of the pictures that stay, and how late the first one is shown.
    fn timed(&self, kept: Vec<(usize, Placed)>) -> (Vec<Placed>, i64) {
        let mut shown: Vec<_> = (0..self.samples.len()).collect();
        // a picture that no decoder showed keeps its place in the file
        shown.sort_by_key(|&index| {
            let rank = self.samples.get(index).and_then(|sample| sample.rank);
            rank.map_or(index, |rank| rank as usize)
        });
        let mut places: Vec<_> = kept.iter().map(|&(index, _)| index).collect();
        if self.sound.is_none() {
            // pictures left out leave no gap: nothing else in the new file has to stay in step with them
            shown.retain(|index| places.binary_search(index).is_ok());
            places = (0..places.len()).collect();
        }
        let mut ranks = vec![0; self.samples.len()];
        for (rank, index) in (0..).zip(shown) {
            if let Some(slot) = ranks.get_mut(index) {
                *slot = rank;
            }
        }
        let timed = kept.into_iter().zip(places).map(|((index, placed), place)| {
            let rank = ranks.get(index).copied().unwrap_or(0);
            (placed, self.ticks(place), self.ticks(rank))
        });
        let timed: Vec<_> = timed.collect();
        let delay = timed.iter().map(|(_, dts, pts)| dts - pts).max().unwrap_or(0).max(0);
        let samples = timed.into_iter().map(|(placed, dts, pts)| Placed {
            dts,
            composition: i32::try_from(pts - dts + delay).unwrap_or(0),
            ..placed
        });
        (samples.collect(), delay)
    }
}
