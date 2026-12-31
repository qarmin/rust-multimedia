//! Bare streams of AV1: open bitstream units one after the other (section 5 of the specification), or with the lengths
//! of temporal units, frames and units in front (its annex B).

use std::{borrow::Cow, ops::Range};

use super::{
    Demuxer,
    numbered::{Numbers, Start, set_rate},
};
use crate::{
    codecs::{
        av1::{Unit, read_leb128},
        av1_sequence::Av1Sequence,
        parameters,
    },
    error::{Error, Result},
    format::starts_with_obus,
    limits::{Cancel, Limits},
    media::{MediaInfo, Orientation, Packet, TimeBase, Track, TrackKind, VideoCodec, VideoTrack},
    search::occurrences,
};

const TRACK_ID: u32 = 1;
const TEMPORAL_DELIMITER: u8 = 2;
const DELIMITER: &[u8] = &[0x12, 0];

#[derive(Debug, Clone)]
pub struct ObuDemuxer<'a> {
    data: &'a [u8],
    limits: Limits,
    cancel: Cancel,
    info: MediaInfo,
    has_lengths: bool,
    position: usize,
    numbers: Numbers,
}

const fn malformed(what: &'static str, offset: usize) -> Error {
    Error::Malformed {
        what,
        offset: offset as u64,
    }
}

impl<'a> ObuDemuxer<'a> {
    pub fn new(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Result<Self> {
        let mut demuxer = Self {
            data,
            limits,
            cancel: cancel.clone(),
            info: MediaInfo {
                duration: None,
                tracks: Vec::new(),
            },
            has_lengths: !starts_with_obus(data),
            position: 0,
            numbers: Numbers::default(),
        };
        let first = demuxer.next_packet()?;
        let rate = first
            .as_ref()
            .and_then(|packet| Av1Sequence::of_packet(&packet.data)?.rate);
        let size = first.and_then(|packet| parameters::picture_size(VideoCodec::Av1, &packet.data));
        let (width, height) = size.ok_or_else(|| malformed("AV1 stream without a sequence header", 0))?;
        let mut track = Track {
            id: TRACK_ID,
            kind: TrackKind::Video(VideoTrack {
                codec: VideoCodec::Av1,
                width,
                height,
                orientation: Orientation::UPRIGHT,
                pixel_aspect: None,
                color: Default::default(),
                hdr: Default::default(),
                scanning: None,
            }),
            time_base: TimeBase::new(1, 1),
            duration: None,
            packet_count: None,
            byte_count: None,
            nominal_frame_rate: None,
            codec_config: Vec::new(),
        };
        set_rate(&mut track, rate);
        demuxer.info.tracks.push(track);
        demuxer.rewind();
        Ok(demuxer)
    }

    fn rest(&self, from: usize) -> &'a [u8] {
        self.data.get(from..).unwrap_or_default()
    }

    /// Moves behind the units up to the next delimiter and returns where they are.
    fn next_units(&mut self) -> Result<Range<usize>> {
        let start = self.position;
        while self.position < self.data.len() {
            let unit = Unit::first(self.rest(self.position)).filter(|unit| unit.has_size);
            let Some(unit) = unit else {
                let at = self.position;
                self.position = self.next_delimiter(at + 1);
                return Err(malformed("open bitstream unit", at));
            };
            if unit.kind == TEMPORAL_DELIMITER && self.position > start {
                break;
            }
            self.position += unit.end;
        }
        Ok(start..self.position)
    }

    fn next_delimiter(&self, from: usize) -> usize {
        // the header of a unit with a size follows, whose highest and lowest bits are zero
        let is_header = |at: usize| {
            let following = self.data.get(at + DELIMITER.len());
            following.is_some_and(|header| header & 0b1000_0011 == Unit::HAS_SIZE)
        };
        occurrences(self.data, from, DELIMITER, &self.cancel)
            .find(|&at| is_header(at))
            .unwrap_or(self.data.len())
    }

    /// Reads a length and returns the bytes that it covers.
    fn sized(&self, within: &Range<usize>, what: &'static str) -> Result<Range<usize>> {
        let data = self.data.get(within.clone()).unwrap_or_default();
        let (digits, size) = read_leb128(data).ok_or_else(|| malformed(what, within.start))?;
        let start = within.start + digits;
        if size > within.end - start {
            return Err(malformed(what, within.start));
        }
        Ok(start..start + size)
    }

    /// Reads a temporal unit with lengths and writes its units in the usual form.
    fn next_temporal_unit(&mut self) -> Result<(Range<usize>, Vec<u8>)> {
        let start = self.position;
        // nothing in the file allows finding the next one after a bad length
        self.position = self.data.len();
        let temporal = self.sized(&(start..self.data.len()), "length of a temporal unit")?;
        self.position = temporal.end;
        self.check_size(temporal.len())?;
        let mut units = Vec::with_capacity(temporal.len());
        let mut frames = temporal.clone();
        while !frames.is_empty() {
            let mut frame = self.sized(&frames, "length of a frame")?;
            frames.start = frame.end;
            while !frame.is_empty() {
                let unit = self.sized(&frame, "length of an open bitstream unit")?;
                frame.start = unit.end;
                append(self.data.get(unit.clone()).unwrap_or_default(), &mut units)
                    .ok_or_else(|| malformed("open bitstream unit", unit.start))?;
            }
        }
        Ok((start..temporal.end, units))
    }

    const fn go_to(&mut self, start: Start) {
        self.position = start.position;
        self.numbers.go_to(start.number);
    }

    fn check_size(&self, size: usize) -> Result<()> {
        if size as u64 > self.limits.max_packet_bytes {
            return Err(Error::LimitExceeded {
                what: "access unit size in bytes",
                limit: self.limits.max_packet_bytes,
            });
        }
        Ok(())
    }

    /// The next packet and the bytes of the file it comes from.
    fn next_located(&mut self) -> Result<Option<(Range<usize>, Packet<'a>)>> {
        if self.position >= self.data.len() {
            return Ok(None);
        }
        let position = self.position;
        let (place, data) = if self.has_lengths {
            let (place, units) = self.next_temporal_unit()?;
            (place, Cow::Owned(units))
        } else {
            let place = self.next_units()?;
            self.check_size(place.len())?;
            let data = self.data.get(place.clone()).unwrap_or_default();
            (place, Cow::Borrowed(data))
        };
        let key = parameters::key_test(VideoCodec::Av1).is_some_and(|is_key| is_key(&data));
        let number = self.numbers.take(position, key);
        let packet = Packet {
            track: TRACK_ID,
            offset: place.start as u64,
            pts: Some(number),
            dts: Some(number),
            key,
            new_config: None,
            data,
        };
        Ok(Some((place, packet)))
    }
}

/// Adds a unit that ends with the data, with its size.
fn append(data: &[u8], to: &mut Vec<u8>) -> Option<()> {
    let unit = Unit::first(data)?;
    if unit.has_size {
        to.extend_from_slice(data.get(..unit.end)?);
        return Some(());
    }
    let (header, payload) = data.split_at_checked(unit.header)?;
    let (first, extension) = header.split_first()?;
    to.push(first | Unit::HAS_SIZE);
    to.extend_from_slice(extension);
    let mut size = payload.len();
    while size > 0x7F {
        to.push(size as u8 | 0x80);
        size >>= 7;
    }
    to.push(size as u8);
    to.extend_from_slice(payload);
    Some(())
}

impl<'a> Demuxer<'a> for ObuDemuxer<'a> {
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
        Ok(self.next_located()?.map(|(_, packet)| packet))
    }

    fn rewind(&mut self) {
        self.position = 0;
        self.numbers.go_to(0);
    }

    fn seek(&mut self, _track: u32, pts: i64) -> Result<()> {
        let front = Start { position: 0, number: 0 };
        let mut target = self.numbers.key_before(pts).unwrap_or(front);
        self.go_to(target);
        while self.numbers.next() <= pts {
            self.cancel.check()?;
            let start = Start {
                position: self.position,
                number: self.numbers.next(),
            };
            match self.next_packet() {
                Ok(Some(packet)) if packet.key => target = start,
                // what cannot be read has no number
                Ok(Some(_)) | Err(_) => {}
                Ok(None) => break,
            }
        }
        self.go_to(target);
        Ok(())
    }
}

/// Units one after the other, whatever the form of the old file.
#[cfg(feature = "rewrite")]
struct UnitWriter<'a>(super::Output<'a>);

#[cfg(feature = "rewrite")]
impl<'a> super::rewrite::Writer<'a> for UnitWriter<'a> {
    fn add(&mut self, packet: super::rewrite::NewPacket<'a>) -> Result<()> {
        // the lengths of annex B separate pictures without it as well
        if Unit::first(&packet.data).is_none_or(|unit| unit.kind != TEMPORAL_DELIMITER) {
            self.0.push(DELIMITER);
        }
        self.0.add(packet.data);
        Ok(())
    }

    fn finish(self: Box<Self>) -> Result<super::Output<'a>> {
        Ok(self.0)
    }
}

#[cfg(feature = "rewrite")]
impl<'a> super::rewrite::Rewrite<'a> for ObuDemuxer<'a> {
    #[cfg(feature = "edit")]
    fn set_frame_rate(&mut self, rate: (u32, u32)) -> Result<()> {
        super::numbered::replace_rate(&mut self.info, rate)
    }

    fn writer(&self, _changes: &super::rewrite::Changes) -> Result<super::rewrite::BoxedWriter<'a>> {
        Ok(Box::new(UnitWriter(super::Output::new(self.data))))
    }

    fn rewrite(
        &mut self,
        choose: &mut super::rewrite::Choose<'_>,
        _changes: &super::rewrite::Changes,
        sink: &mut super::rewrite::Sink<'_, 'a>,
    ) -> Result<()> {
        self.rewind();
        let mut output = super::Output::new(self.data);
        loop {
            match self.next_located() {
                Ok(Some((place, packet))) => match choose(&packet) {
                    super::rewrite::Choice::Leave => {}
                    super::rewrite::Choice::Keep(super::rewrite::Kept { data: Some(data), .. })
                        if !self.has_lengths =>
                    {
                        output.add(Cow::Owned(data));
                    }
                    super::rewrite::Choice::Keep(_) => output.copy(place),
                    #[cfg(feature = "edit")]
                    super::rewrite::Choice::Stop => return sink(output),
                },
                Ok(None) => return sink(output),
                Err(_) => self.cancel.check()?,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::ContainerFormat;

    /// Header of a sequence of 64x48 pictures.
    const SEQUENCE: [u8; 9] = [0, 0, 0, 0b010, 0b1010_1111, 0b1111_0111, 0b1000_0000, 0, 0];

    #[test]
    fn both_forms_give_the_same_packets() {
        let sequence = [&[0x0A, 9], &SEQUENCE[..]].concat();
        let bare = [
            &[0x12, 0],
            &sequence[..],
            &[0x32, 2, 0x10, 7],
            &[0x12, 0, 0x32, 1, 0x30],
        ]
        .concat();
        let first = [&[1, 0x10, 10, 0x08], &SEQUENCE[..], &[3, 0x30, 0x10, 7]].concat();
        let size = first.len() as u8;
        let sized = [&[size + 1, size], &first[..], &[6, 5, 1, 0x10, 2, 0x30, 0x30]].concat();
        for data in [&bare, &sized] {
            assert_eq!(ContainerFormat::detect(data), Some(ContainerFormat::Obu));
        }
        let packets = |data: &[u8]| {
            let mut demuxer = ObuDemuxer::new(data, Limits::default(), &Cancel::default()).unwrap();
            let video = *demuxer.info().tracks[0].video().unwrap();
            assert_eq!((video.width, video.height), (64, 48));
            let mut packets = Vec::new();
            while let Some(packet) = demuxer.next_packet().unwrap() {
                packets.push((packet.key, packet.data.into_owned()));
            }
            packets
        };
        assert_eq!(packets(&bare), packets(&sized));
        assert_eq!(packets(&bare).len(), 2);
        assert!(packets(&bare)[0].0);
    }

    #[cfg(feature = "rewrite")]
    #[test]
    fn pictures_with_lengths_become_units_with_delimiters() {
        use crate::containers::rewrite::{Changes, Choice, Kept, Rewrite};

        let sequence = [&[1, 0x10, 10, 0x08], &SEQUENCE[..], &[3, 0x30, 0x10, 7]].concat();
        let size = sequence.len() as u8;
        let without_delimiter = [&[size - 1, size - 2], &sequence[2..]].concat();
        let sized = [&[size + 1, size], &sequence[..], &without_delimiter].concat();
        let mut demuxer = ObuDemuxer::new(&sized, Limits::default(), &Cancel::default()).unwrap();
        let mut writer = demuxer.writer(&Changes::default()).unwrap();
        demuxer
            .copy_into(
                &mut *writer,
                None,
                &mut |_| Choice::Keep(Kept::default()),
                &|packet| packet,
                &mut |_| Ok(()),
            )
            .unwrap();
        let picture = [&[0x12, 0, 0x0A, 9], &SEQUENCE[..], &[0x32, 2, 0x10, 7]].concat();
        assert_eq!(&*writer.finish().unwrap().to_bytes(), picture.repeat(2));
    }

    #[test]
    fn a_broken_unit_costs_only_the_packets_up_to_the_next_delimiter() {
        let sequence = [&[0x12, 0, 0x0A, 9], &SEQUENCE[..]].concat();
        let data = [&sequence[..], &[0x12, 0, 0x32, 90, 1], &sequence].concat();
        let mut demuxer = ObuDemuxer::new(&data, Limits::default(), &Cancel::default()).unwrap();
        assert!(demuxer.next_packet().unwrap().is_some());
        demuxer.next_packet().unwrap_err();
        assert_eq!(&*demuxer.next_packet().unwrap().unwrap().data, sequence);
        assert!(demuxer.next_packet().unwrap().is_none());
    }
}
