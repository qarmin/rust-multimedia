//! Frames of DV one behind the other, as camcorders send them, SMPTE ST 314. Their sound lies inside of them.

use std::borrow::Cow;

use super::{Demuxer, numbered::set_rate};
use crate::{
    decoders::{common::dv::is_frame, dv::Description},
    error::{Error, Result},
    format::dv_start,
    limits::{Cancel, Limits},
    media::{MediaInfo, Orientation, Packet, TimeBase, Track, TrackKind, VideoCodec, VideoTrack},
};

const TRACK_ID: u32 = 1;

#[derive(Debug, Clone)]
pub struct DvDemuxer<'a> {
    data: &'a [u8],
    limits: Limits,
    cancel: Cancel,
    info: MediaInfo,
    /// Bytes of a frame.
    size: usize,
    /// Behind what a recording that begins anywhere has in front of its first frame.
    first: usize,
    position: usize,
    /// Of the next frame.
    number: i64,
}

impl<'a> DvDemuxer<'a> {
    pub fn new(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Result<Self> {
        let first = dv_start(data).ok_or(Error::UnknownFormat)?;
        let frame = data.get(first..).unwrap_or_default();
        let Ok(description) = Description::read(frame) else {
            return Err(Error::Unsupported("this kind of DV".to_owned()));
        };
        let mut track = Track {
            id: TRACK_ID,
            kind: TrackKind::Video(VideoTrack {
                codec: VideoCodec::Dv,
                width: description.width,
                height: description.height,
                orientation: Orientation::UPRIGHT,
                pixel_aspect: description.pixel_aspect,
                color: Default::default(),
                hdr: Default::default(),
                scanning: Some(description.scanning),
            }),
            time_base: TimeBase::new(1, 1),
            duration: None,
            packet_count: None,
            byte_count: None,
            nominal_frame_rate: None,
            codec_config: Vec::new(),
        };
        set_rate(&mut track, Some(description.rate));
        // only a guess where something is missing, but there is nothing better without reading everything
        let count = frame.len().div_ceil(description.size) as u32;
        let (pictures, seconds) = description.rate;
        let duration = std::time::Duration::from_secs(seconds.into()) * count / pictures;
        track.duration = Some(duration);
        Ok(Self {
            data,
            limits,
            cancel: cancel.clone(),
            info: MediaInfo {
                duration: Some(duration),
                tracks: vec![track],
            },
            size: description.size,
            first,
            position: first,
            number: 0,
        })
    }

    fn begins_frame(&self, position: usize) -> bool {
        self.data.get(position..).is_some_and(is_frame)
    }

    /// The first frame within the range.
    fn find_frame(&self, from: usize, to: usize) -> Result<Option<usize>> {
        /// The second block, as the header may be damaged. The bits that are reserved are ones.
        const TIME_CODES: &[u8] = &[0x3F, 7, 0];
        const PLACE: usize = 80;
        let end = to.saturating_add(PLACE).min(self.data.len());
        let searched = self.data.get(from..end).unwrap_or_default();
        for found in memchr::memmem::find_iter(searched, TIME_CODES) {
            self.cancel.check()?;
            if let Some(start) = (from + found).checked_sub(PLACE).filter(|&start| start >= from)
                && self.begins_frame(start)
            {
                return Ok(Some(start));
            }
        }
        Ok(None)
    }
}

impl<'a> Demuxer<'a> for DvDemuxer<'a> {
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
        let start = self.position;
        let length = self.data.len();
        if start >= length {
            return Ok(None);
        }
        if !self.begins_frame(start) {
            self.position = self.find_frame(start, length)?.unwrap_or(length);
            return Err(Error::Malformed {
                what: "start of a DV frame",
                offset: start as u64,
            });
        }
        let end = (start + self.size).min(length);
        // when a part is lost the next frame comes too early
        let end = if end == length || self.begins_frame(end) {
            end
        } else {
            self.find_frame(start + 1, end)?.unwrap_or(end)
        };
        let size = (end - start) as u64;
        self.position = end;
        if size > self.limits.max_packet_bytes {
            return Err(Error::LimitExceeded {
                what: "DV frame size in bytes",
                limit: self.limits.max_packet_bytes,
            });
        }
        let number = self.number;
        self.number += 1;
        Ok(Some(Packet {
            track: TRACK_ID,
            offset: start as u64,
            pts: Some(number),
            dts: Some(number),
            key: true,
            new_config: None,
            data: Cow::Borrowed(self.data.get(start..end).unwrap_or_default()),
        }))
    }

    fn rewind(&mut self) {
        self.position = self.first;
        self.number = 0;
    }

    fn seek(&mut self, _track: u32, pts: i64) -> Result<()> {
        self.rewind();
        let wanted = usize::try_from(pts).unwrap_or(0);
        let place = wanted
            .checked_mul(self.size)
            .and_then(|bytes| bytes.checked_add(self.first));
        // where nothing is lost all frames are where they should be
        if let Some(place) = place.filter(|&place| self.begins_frame(place)) {
            self.position = place;
            self.number = wanted as i64;
            return Ok(());
        }
        let mut target = (self.position, self.number);
        while self.number <= pts && self.position < self.data.len() {
            self.cancel.check()?;
            let before = (self.position, self.number);
            if let Ok(Some(_)) = self.next_packet() {
                target = before;
            }
        }
        (self.position, self.number) = target;
        Ok(())
    }
}

#[cfg(feature = "rewrite")]
struct DvWriter<'a>(super::Output<'a>);

#[cfg(feature = "rewrite")]
impl<'a> super::rewrite::Writer<'a> for DvWriter<'a> {
    fn add(&mut self, packet: super::rewrite::NewPacket<'a>) -> Result<()> {
        self.0.add(packet.data);
        Ok(())
    }

    fn finish(self: Box<Self>) -> Result<super::Output<'a>> {
        Ok(self.0)
    }
}

#[cfg(feature = "rewrite")]
impl<'a> super::rewrite::Rewrite<'a> for DvDemuxer<'a> {
    fn writer(&self, _changes: &super::rewrite::Changes) -> Result<super::rewrite::BoxedWriter<'a>> {
        Ok(Box::new(DvWriter(super::Output::new(self.data))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::ContainerFormat;

    const FRAME: usize = 144_000;

    /// A frame of home video with 50 fields without pictures in it.
    fn frame(mark: u8) -> Vec<u8> {
        let mut frame = vec![0xFF; FRAME];
        for (block, id) in [
            [0x1F, 7, 0],
            [0x3F, 7, 0],
            [0x3F, 7, 1],
            [0x5F, 7, 0],
            [0x5F, 7, 1],
            [0x5F, 7, 2],
        ]
        .iter()
        .enumerate()
        {
            frame[block * 80..][..3].copy_from_slice(id);
        }
        frame[3] = 0xBF;
        frame[4] = 0xF8;
        frame[FRAME - 1] = mark;
        frame
    }

    fn numbers_and_ends(data: &[u8]) -> Vec<Option<(i64, u8)>> {
        let mut demuxer = DvDemuxer::new(data, Limits::default(), &Cancel::default()).unwrap();
        std::iter::from_fn(|| demuxer.next_packet().transpose())
            .map(|packet| {
                packet
                    .ok()
                    .map(|packet| (packet.pts.unwrap(), *packet.data.last().unwrap()))
            })
            .collect()
    }

    #[test]
    fn frames_are_found_around_lost_bytes() {
        let whole = [frame(1), frame(2), frame(3)].concat();
        assert_eq!(ContainerFormat::detect(&whole), Some(ContainerFormat::Dv));
        assert_eq!(numbers_and_ends(&whole), [Some((0, 1)), Some((1, 2)), Some((2, 3))]);
        let mut shorter = whole.clone();
        shorter.drain(FRAME + 1000..FRAME + 1777);
        assert_eq!(numbers_and_ends(&shorter), [Some((0, 1)), Some((1, 2)), Some((2, 3))]);
        let longer = [&[0; 5000], &whole[..FRAME], &[9; 333], &whole[FRAME..]].concat();
        assert_eq!(
            numbers_and_ends(&longer),
            [Some((0, 1)), None, Some((1, 2)), Some((2, 3))]
        );
        for data in [whole, shorter, longer] {
            let mut demuxer = DvDemuxer::new(&data, Limits::default(), &Cancel::default()).unwrap();
            for (wanted, found) in [(2, 3), (0, 1), (1, 2), (9, 3)] {
                demuxer.seek(TRACK_ID, wanted).unwrap();
                let packet = demuxer.next_packet().unwrap().unwrap();
                assert_eq!(packet.data.last(), Some(&found));
            }
        }
    }

    #[test]
    fn frames_of_two_channels_in_another_container_are_not_taken_for_dv() {
        let mut second = frame(2);
        second[1] = 0x0F;
        let whole = [frame(1), second].concat();
        let lost_start = [&[0; 5000], &whole[..], &whole, &whole].concat();
        assert_eq!(ContainerFormat::detect(&lost_start), Some(ContainerFormat::Dv));
        let with_headers = [&[1; 276][..], &whole, &[1; 29], &whole, &[1; 29], &whole].concat();
        assert_eq!(ContainerFormat::detect(&with_headers), None);
    }
}
