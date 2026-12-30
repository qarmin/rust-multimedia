//! Bare video streams without a container, units with start codes cut into access units.

use std::{borrow::Cow, ops::Range};

use super::{
    Demuxer,
    numbered::{Numbers, Start, set_rate},
    telecine::real_rate,
    units::{Cutter, START_CODE, unit_start},
};
#[cfg(feature = "mpeg4")]
use crate::codecs::rate::rate_of_times;
use crate::{
    codecs::{
        order::{Field, Fields},
        parameters,
        rate::frame_rate,
    },
    error::{Error, Result},
    limits::{Cancel, Limits},
    media::{MediaInfo, Orientation, Packet, TimeBase, Track, TrackKind, VideoCodec, VideoTrack},
};

const TRACK_ID: u32 = 1;
/// How far from the start the size of the picture is looked for.
const PROBE_BYTES: usize = 1 << 20;

#[derive(Debug, Clone)]
pub struct ElementaryDemuxer<'a> {
    data: &'a [u8],
    limits: Limits,
    cancel: Cancel,
    info: MediaInfo,
    codec: VideoCodec,
    /// Start code of the next unit, or the end of the data.
    position: usize,
    cutter: Cutter,
    numbers: Numbers,
    /// Of H.264, where each field has an access unit of its own.
    fields: Option<Fields>,
}

impl<'a> ElementaryDemuxer<'a> {
    pub fn new(data: &'a [u8], codec: VideoCodec, limits: Limits, cancel: &Cancel) -> Result<Self> {
        let mut demuxer = Self {
            data,
            limits,
            cancel: cancel.clone(),
            info: MediaInfo::default(),
            codec,
            position: 0,
            cutter: Cutter::new(codec),
            numbers: Numbers::default(),
            fields: (codec == VideoCodec::H264).then(Fields::new),
        };
        let ((width, height), rate) = demuxer.find_settings().ok_or(Error::Malformed {
            what: "video stream: no sequence parameters",
            offset: 0,
        })?;
        let rate = match codec {
            #[cfg(feature = "mpeg4")]
            VideoCodec::Mpeg4Part2 => rate_of_times(data.get(..PROBE_BYTES).unwrap_or(data)),
            _ => rate.map(|announced| real_rate(codec, announced, data, cancel)),
        };
        let mut track = Track {
            id: TRACK_ID,
            kind: TrackKind::Video(VideoTrack {
                codec,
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

    /// Size of the pictures, and how many come in how many seconds.
    fn find_settings(&mut self) -> Option<((u32, u32), Option<(u32, u32)>)> {
        self.rewind();
        let mut told_before = None;
        while self.position < self.data.len().min(PROBE_BYTES) {
            let end = self.next_start_code(self.position + START_CODE.len());
            let unit = self.data.get(self.position + START_CODE.len()..end)?;
            self.position = end;
            let rate = frame_rate(self.codec, unit).or(told_before);
            if let Some(size) = parameters::picture_size(self.codec, unit) {
                return Some((size, rate));
            }
            told_before = rate;
        }
        None
    }

    /// Where the next access unit is, and whether it is a key picture.
    fn next_access_unit(&mut self) -> Result<Option<(Range<usize>, bool)>> {
        let start = self.position;
        if start >= self.data.len() {
            return Ok(None);
        }
        let mut cutter = self.cutter.anew();
        let mut finished = None;
        while finished.is_none() && self.position < self.data.len() {
            self.cancel.check()?;
            let unit = self.data.get(self.position + START_CODE.len()..).unwrap_or_default();
            finished = cutter.observe(unit);
            if finished.is_none() {
                self.position = self.next_start_code(self.position + START_CODE.len());
            }
        }
        let is_key = finished.unwrap_or_else(|| cutter.finish()).is_key;
        self.cutter = cutter;
        let start = unit_start(self.codec, self.data, start);
        let end = unit_start(self.codec, self.data, self.position);
        Ok(Some((start..end, is_key)))
    }

    fn field_in(&mut self, place: &Range<usize>) -> Option<Field> {
        let data = self.data.get(place.clone())?;
        self.fields.as_mut()?.first_in(data)
    }

    const fn go_to(&mut self, start: Start) {
        self.position = start.position;
        self.numbers.go_to(start.number);
    }

    /// Position of the first start code at or after `from`.
    fn next_start_code(&self, from: usize) -> usize {
        let rest = self.data.get(from..).unwrap_or_default();
        memchr::memmem::find(rest, START_CODE).map_or(self.data.len(), |found| from + found)
    }
}

impl<'a> Demuxer<'a> for ElementaryDemuxer<'a> {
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
        let position = self.position;
        let Some((mut place, mut key)) = self.next_access_unit()? else {
            return Ok(None);
        };
        if let Some(first) = self.field_in(&place) {
            let behind_first = (self.position, self.cutter.clone());
            let second = self.next_access_unit()?;
            let second = second.filter(|(second, _)| self.field_in(second).is_some_and(|next| first.goes_with(next)));
            if let Some((second, is_key)) = second {
                place.end = second.end;
                key |= is_key;
            } else {
                (self.position, self.cutter) = behind_first;
            }
        }
        let number = self.numbers.take(position, key);
        let start = place.start;
        let data = self.data.get(place).unwrap_or_default();
        if data.len() as u64 > self.limits.max_packet_bytes {
            return Err(Error::LimitExceeded {
                what: "access unit size in bytes",
                limit: self.limits.max_packet_bytes,
            });
        }
        Ok(Some(Packet {
            track: TRACK_ID,
            offset: start as u64,
            pts: Some(number),
            dts: Some(number),
            key,
            new_config: None,
            data: Cow::Borrowed(data),
        }))
    }

    fn rewind(&mut self) {
        self.position = self.next_start_code(0);
        self.numbers.go_to(0);
    }

    fn seek(&mut self, _track: u32, pts: i64) -> Result<()> {
        self.rewind();
        let mut target = Start {
            position: self.position,
            number: 0,
        };
        target = self.numbers.key_before(pts).unwrap_or(target);
        self.go_to(target);
        while self.numbers.next() <= pts {
            let start = Start {
                position: self.position,
                number: self.numbers.next(),
            };
            match self.next_packet() {
                Ok(Some(packet)) if packet.key => target = start,
                Ok(Some(_)) | Err(Error::LimitExceeded { .. }) => {}
                Ok(None) => break,
                Err(error) => return Err(error),
            }
        }
        self.go_to(target);
        Ok(())
    }
}

#[cfg(feature = "rewrite")]
struct StreamWriter<'a>(super::Output<'a>);

#[cfg(feature = "rewrite")]
impl<'a> super::rewrite::Writer<'a> for StreamWriter<'a> {
    fn add(&mut self, packet: super::rewrite::NewPacket<'a>) -> Result<()> {
        self.0.add(packet.data);
        Ok(())
    }

    fn finish(self: Box<Self>) -> Result<super::Output<'a>> {
        Ok(self.0)
    }
}

#[cfg(feature = "rewrite")]
impl<'a> super::rewrite::Rewrite<'a> for ElementaryDemuxer<'a> {
    #[cfg(feature = "edit")]
    fn set_frame_rate(&mut self, rate: (u32, u32)) -> Result<()> {
        super::numbered::replace_rate(&mut self.info, rate)
    }

    fn writer(&self, _changes: &super::rewrite::Changes) -> Result<super::rewrite::BoxedWriter<'a>> {
        Ok(Box::new(StreamWriter(super::Output::new(self.data))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPS: &[u8] = &[0, 0, 0, 1, 0x67, 0x42, 0xC0, 0x0A, 0xDD, 0xEC, 0x04, 0x40, 0x00];

    #[test]
    fn packets_are_whole_access_units() {
        let mut data = SPS.to_vec();
        data.extend([0, 0, 0, 1, 0x68, 1]);
        data.extend([0, 0, 1, 0x65, 0x88, 1]);
        data.extend([0, 0, 1, 0x65, 0x40, 2]);
        data.extend([0, 0, 1, 0x41, 0x9A, 3]);
        data.extend([0, 0, 1, 0x09, 0xF0]);
        data.extend([0, 0, 1, 0x41, 0x9A, 4]);
        let mut demuxer =
            ElementaryDemuxer::new(&data, VideoCodec::H264, Limits::default(), &Cancel::default()).unwrap();
        let mut packets = Vec::new();
        while let Some(packet) = demuxer.next_packet().unwrap() {
            packets.push((packet.key, packet.data.last().copied()));
        }
        assert_eq!(packets, [(true, Some(2)), (false, Some(3)), (false, Some(4))]);
    }

    #[test]
    fn slices_in_any_order_are_put_together_by_their_numbers() {
        const BASELINE: &[u8] = &[0, 0, 1, 0x67, 66, 0, 10, 0b1101_1010, 0b0011_0111, 0b1001_0000];
        const PICTURE_SET: &[u8] = &[0, 0, 1, 0x68, 0b1100_1110, 0x38, 0x80];
        /// A slice from the first macroblock on, and one from the third.
        const fn slice(is_first: bool, number: u8) -> [u8; 6] {
            let [first, second] = if is_first {
                [0b1110_0001 | number << 1, 0x80]
            } else {
                [0b0111_1000 | number >> 1, number << 7 | 0x40]
            };
            [0, 0, 1, 0x41, first, second]
        }
        let mut data = [BASELINE, PICTURE_SET].concat();
        for (number, order) in [
            (0, [false, true]),
            (1, [true, false]),
            (2, [false, true]),
            (2, [true, false]),
        ] {
            data.extend(order.map(|is_first| slice(is_first, number)).concat());
        }
        let mut demuxer =
            ElementaryDemuxer::new(&data, VideoCodec::H264, Limits::default(), &Cancel::default()).unwrap();
        let packets = std::iter::from_fn(|| demuxer.next_packet().unwrap());
        let sizes: Vec<_> = packets.map(|packet| packet.data.len()).collect();
        assert_eq!(sizes, [BASELINE.len() + PICTURE_SET.len() + 12, 12, 12, 12]);
    }

    #[test]
    fn slices_of_three_colours_are_one_picture() {
        // a set of the High 4:4:4 Predictive profile with colours on their own; the slices start at the first macroblock
        let set = [0, 0, 1, 0x67, 244, 0, 41, 0b1001_0011, 0b1111_0000];
        let slice = |plane: u8| [0, 0, 1, 0x65, 0b1001_1010 | plane >> 1, plane << 7 | 1, plane];
        let mut data = set.to_vec();
        for plane in [0, 1, 2, 0, 1, 2] {
            data.extend(slice(plane));
        }
        let mut cutter = Cutter::new(VideoCodec::H264);
        let starts: Vec<_> = memchr::memmem::find_iter(&data, START_CODE)
            .map(|start| cutter.observe(&data[start + START_CODE.len()..]).is_some())
            .collect();
        assert_eq!(starts, [false, false, false, false, true, false, false]);
    }
}
