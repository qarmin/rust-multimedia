//! RCV, the plain container that annex L of the VC-1 standard describes for all of its profiles.

use std::borrow::Cow;

use super::Demuxer;
use crate::{
    error::{Error, Result},
    limits::{Cancel, Limits},
    media::{MediaInfo, Orientation, Packet, TimeBase, Track, TrackKind, VideoCodec, VideoTrack},
    reader::ByteReader,
};

const TRACK_ID: u32 = 1;
const FRAME_HEADER: usize = 8;
const MILLISECONDS: u32 = 1000;
/// The upper bits of the settings of the advanced profile.
const ADVANCED: u8 = 0b1100_0000;
const MAX_SETTINGS: usize = 64;
/// In the highest byte of the size of a frame.
const KEY: u8 = 0x80;

#[derive(Debug, Clone)]
pub struct RcvDemuxer<'a> {
    data: &'a [u8],
    limits: Limits,
    cancel: Cancel,
    info: MediaInfo,
    first_frame: usize,
    position: usize,
}

impl<'a> RcvDemuxer<'a> {
    pub fn new(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Result<Self> {
        const MALFORMED: Error = Error::Malformed {
            what: "RCV header",
            offset: 0,
        };
        let mut header = ByteReader::new(data, 0, "RCV header");
        header.skip(size_of::<u32>())?;
        let length = header.u32_le()? as usize;
        if !(size_of::<u32>()..=MAX_SETTINGS).contains(&length) {
            return Err(MALFORMED);
        }
        let settings = header.bytes(length)?;
        let (height, width) = (header.u32_le()?, header.u32_le()?);
        let rest = header.u32_le()? as usize;
        if rest > MAX_SETTINGS {
            return Err(MALFORMED);
        }
        header.skip(rest)?;
        let is_advanced = settings.first().is_some_and(|first| first & ADVANCED == ADVANCED);
        let track = Track {
            id: TRACK_ID,
            kind: TrackKind::Video(VideoTrack {
                codec: if is_advanced { VideoCodec::Vc1 } else { VideoCodec::Wmv3 },
                width,
                height,
                orientation: Orientation::UPRIGHT,
                pixel_aspect: None,
                color: Default::default(),
                hdr: Default::default(),
                scanning: None,
            }),
            time_base: TimeBase::new(1, MILLISECONDS),
            duration: None,
            packet_count: None,
            byte_count: None,
            nominal_frame_rate: None,
            codec_config: if is_advanced { Vec::new() } else { settings.to_vec() },
        };
        let first_frame = 5 * size_of::<u32>() + length + rest;
        Ok(Self {
            data,
            limits,
            cancel: cancel.clone(),
            info: MediaInfo {
                duration: None,
                tracks: vec![track],
            },
            first_frame,
            position: first_frame,
        })
    }
}

impl<'a> Demuxer<'a> for RcvDemuxer<'a> {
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
        let rest = self.data.get(start..).unwrap_or_default();
        if rest.is_empty() {
            return Ok(None);
        }
        // nothing in the file allows finding the next frame after a bad size
        self.position = self.data.len();
        let mut reader = ByteReader::new(rest, start as u64, "RCV frame");
        let [low, middle, high, flags] = reader.array()?;
        let size = u32::from_le_bytes([low, middle, high, 0]);
        let time = i64::from(reader.u32_le()?);
        if u64::from(size) > self.limits.max_packet_bytes {
            return Err(Error::Malformed {
                what: "RCV frame size",
                offset: start as u64,
            });
        }
        let data = reader.bytes(size as usize)?;
        self.position = start + FRAME_HEADER + size as usize;
        Ok(Some(Packet {
            track: TRACK_ID,
            offset: (start + FRAME_HEADER) as u64,
            pts: Some(time),
            dts: Some(time),
            key: flags & KEY != 0,
            new_config: None,
            data: Cow::Borrowed(data),
        }))
    }

    fn rewind(&mut self) {
        self.position = self.first_frame;
    }

    fn seek(&mut self, _track: u32, pts: i64) -> Result<()> {
        self.rewind();
        let mut target = self.position;
        loop {
            self.cancel.check()?;
            let start = self.position;
            match self.next_packet() {
                Ok(Some(packet)) if packet.pts.is_some_and(|found| found > pts) => break,
                Ok(Some(packet)) if packet.key => target = start,
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => break,
            }
        }
        self.position = target;
        Ok(())
    }
}

#[cfg(feature = "rewrite")]
struct RcvWriter<'a> {
    header: Vec<u8>,
    frames: super::Output<'a>,
    count: u32,
}

#[cfg(feature = "rewrite")]
impl<'a> super::rewrite::Writer<'a> for RcvWriter<'a> {
    fn add(&mut self, packet: super::rewrite::NewPacket<'a>) -> Result<()> {
        let [low, middle, high, _] = (packet.data.len() as u32).to_le_bytes();
        let time = u32::try_from(packet.pts.unwrap_or(0)).unwrap_or(0);
        self.frames.push(&[low, middle, high, if packet.key { KEY } else { 0 }]);
        self.frames.push(&time.to_le_bytes());
        self.frames.add(packet.data);
        self.count += 1;
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> Result<super::Output<'a>> {
        const COUNT_BYTES: usize = 3;
        if let Some(field) = self.header.get_mut(..COUNT_BYTES) {
            field.copy_from_slice(&self.count.to_le_bytes()[..COUNT_BYTES]);
        }
        let mut output = super::Output::new(self.frames.input());
        output.push(&self.header);
        output.append(self.frames);
        Ok(output)
    }
}

#[cfg(feature = "rewrite")]
impl<'a> super::rewrite::Rewrite<'a> for RcvDemuxer<'a> {
    fn writer(&self, _changes: &super::rewrite::Changes) -> Result<super::rewrite::BoxedWriter<'a>> {
        Ok(Box::new(RcvWriter {
            header: self.data.get(..self.first_frame).unwrap_or_default().to_vec(),
            frames: super::Output::new(self.data),
            count: 0,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::ContainerFormat;

    #[test]
    fn reads_frames() {
        let words = |words: &[u32]| words.iter().flat_map(|word| word.to_le_bytes()).collect::<Vec<_>>();
        let mut data = words(&[0xC500_0002, 4]);
        data.extend([0x41, 0xF3, 0x80, 0x01]);
        data.extend(words(&[576, 720, 12, 0, 0, 25, 0x8000_0003, 0]));
        data.extend([1, 2, 3]);
        data.extend(words(&[0, 40]));
        assert_eq!(ContainerFormat::detect(&data), Some(ContainerFormat::Rcv));
        let mut demuxer = RcvDemuxer::new(&data, Limits::default(), &Cancel::default()).unwrap();
        let video = *demuxer.info().tracks[0].video().unwrap();
        assert_eq!((video.codec, video.width, video.height), (VideoCodec::Wmv3, 720, 576));
        let first = demuxer.next_packet().unwrap().unwrap();
        assert_eq!((first.key, first.pts, &*first.data), (true, Some(0), &[1, 2, 3][..]));
        let second = demuxer.next_packet().unwrap().unwrap();
        assert_eq!((second.key, second.pts, second.data.len()), (false, Some(40), 0));
        assert!(demuxer.next_packet().unwrap().is_none());
    }
}
