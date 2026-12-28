//! IVF, the plain container of the VP8, VP9 and AV1 reference tools.

mod frames;
mod header;
#[cfg(test)]
mod tests;

use std::borrow::Cow;

use frames::{FRAME_HEADER, Frame, next_frames};
use header::Header;

use super::Demuxer;
use crate::{
    codecs::parameters,
    error::{Error, Result},
    limits::{Cancel, Limits},
    media::{MediaInfo, Orientation, Packet, Track, TrackKind, VideoTrack},
};

const TRACK_ID: u32 = 1;

#[derive(Debug, Clone)]
pub struct IvfDemuxer<'a> {
    data: &'a [u8],
    limits: Limits,
    cancel: Cancel,
    info: MediaInfo,
    errors: Vec<Error>,
    header: Header,
    position: usize,
    /// A frame whose size is wrong, up to where the next one begins. It is read next.
    corrected: Option<Frame>,
    /// Frames are missing in front of the one that is read next.
    #[cfg(feature = "repair")]
    is_behind_gap: bool,
    /// The last packet refers to frames that are missing.
    #[cfg(feature = "repair")]
    is_last_damaged: bool,
}

impl<'a> IvfDemuxer<'a> {
    pub fn new(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Result<Self> {
        let (header, errors) = Header::read(data)?.corrected(data)?;
        Ok(Self::with(data, header, errors, limits, cancel))
    }

    /// Looks for the frames of a file whose header is lost.
    #[cfg(feature = "repair")]
    pub(crate) fn recover(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Option<Self> {
        let start = next_frames(data, header::MIN_HEADER..data.len(), cancel).ok()??;
        let header = Header::found(data, start)?;
        Some(Self::with(data, header, Vec::new(), limits, cancel))
    }

    fn with(data: &'a [u8], header: Header, errors: Vec<Error>, limits: Limits, cancel: &Cancel) -> Self {
        let track = Track {
            id: TRACK_ID,
            kind: TrackKind::Video(VideoTrack {
                codec: header.codec,
                width: header.width,
                height: header.height,
                orientation: Orientation::UPRIGHT,
                pixel_aspect: None,
                color: Default::default(),
                hdr: Default::default(),
                scanning: None,
            }),
            time_base: header.time_base,
            duration: None,
            packet_count: None,
            byte_count: None,
            nominal_frame_rate: None,
            codec_config: Vec::new(),
        };
        Self {
            data,
            limits,
            cancel: cancel.clone(),
            info: MediaInfo {
                duration: None,
                tracks: vec![track],
            },
            errors,
            header,
            position: header.size,
            corrected: None,
            #[cfg(feature = "repair")]
            is_behind_gap: false,
            #[cfg(feature = "repair")]
            is_last_damaged: false,
        }
    }

    fn go_to(&mut self, position: usize) {
        self.position = position;
        self.corrected = None;
        #[cfg(feature = "repair")]
        {
            self.is_behind_gap = false;
        }
    }

    const fn is_allowed(&self, frame: &Frame) -> bool {
        (frame.end - frame.start - FRAME_HEADER) as u64 <= self.limits.max_packet_bytes
    }

    /// Whether the next frame seems to be where this one ends.
    fn is_followed(&self, frame: &Frame) -> bool {
        Frame::at(self.data, frame.end).is_some_and(|next| !next.data().is_empty() && frame.is_before(&next))
    }

    /// Goes on behind the frame.
    fn take(&mut self, frame: &Frame) -> Packet<'a> {
        self.position = frame.end;
        let data = self.data.get(frame.data()).unwrap_or_default();
        let key = parameters::key_test(self.header.codec).is_some_and(|is_key| is_key(data));
        #[cfg(feature = "repair")]
        {
            self.is_last_damaged = self.is_behind_gap && !key;
            self.is_behind_gap = false;
        }
        let pts = i64::try_from(frame.pts).ok();
        Packet {
            track: TRACK_ID,
            offset: frame.data().start as u64,
            pts,
            dts: pts,
            key,
            new_config: None,
            data: Cow::Borrowed(data),
        }
    }
}

impl<'a> Demuxer<'a> for IvfDemuxer<'a> {
    fn boxed_clone(&self) -> Box<dyn Demuxer<'a> + Send + 'a> {
        Box::new(self.clone())
    }

    fn info(&self) -> &MediaInfo {
        &self.info
    }

    fn structure_errors(&self) -> &[Error] {
        &self.errors
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'a>>> {
        if let Some(frame) = self.corrected.take() {
            return Ok(Some(self.take(&frame)));
        }
        let start = self.position;
        let length = self.data.len();
        if start >= length {
            return Ok(None);
        }
        let frame = Frame::at(self.data, start).filter(|frame| self.is_allowed(frame));
        if let Some(frame) = frame
            && (frame.end == length || self.is_followed(&frame))
        {
            return Ok(Some(self.take(&frame)));
        }
        // a size that is too large hides the frames behind it
        let searched = start + FRAME_HEADER..frame.map_or(length, |frame| frame.end);
        self.position = length;
        let next = next_frames(self.data, searched, &self.cancel)?.and_then(|next| Frame::at(self.data, next));
        let Some(next) = next else {
            return frame.map_or(
                Err(Error::Truncated {
                    what: "IVF frame",
                    offset: start as u64,
                }),
                |frame| Ok(Some(self.take(&frame))),
            );
        };
        self.position = next.start;
        self.corrected = Frame::time_at(self.data, start)
            .map(|pts| Frame {
                start,
                end: next.start,
                pts,
            })
            .filter(|frame| frame.is_before(&next) && self.is_allowed(frame));
        #[cfg(feature = "repair")]
        {
            self.is_behind_gap |= self.corrected.is_none();
        }
        Err(Error::Malformed {
            what: "IVF frame size",
            offset: start as u64,
        })
    }

    fn rewind(&mut self) {
        self.go_to(self.header.size);
    }

    fn seek(&mut self, _track: u32, pts: i64) -> Result<()> {
        self.rewind();
        let mut target = self.position;
        loop {
            self.cancel.check()?;
            let start = self.corrected.map_or(self.position, |frame| frame.start);
            match self.next_packet() {
                Ok(Some(packet)) if packet.pts.is_some_and(|found| found > pts) => break,
                Ok(Some(packet)) if packet.key => target = start,
                Ok(Some(_)) | Err(_) => {}
                Ok(None) => break,
            }
        }
        self.go_to(target);
        Ok(())
    }
}

#[cfg(feature = "rewrite")]
struct IvfWriter<'a> {
    header: Vec<u8>,
    frames: super::Output<'a>,
    count: u32,
}

#[cfg(feature = "rewrite")]
impl<'a> super::rewrite::Writer<'a> for IvfWriter<'a> {
    fn add(&mut self, packet: super::rewrite::NewPacket<'a>) -> Result<()> {
        self.frames.push(&(packet.data.len() as u32).to_le_bytes());
        self.frames.push(&packet.pts.unwrap_or(0).to_le_bytes());
        self.frames.add(packet.data);
        self.count += 1;
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> Result<super::Output<'a>> {
        const COUNT_AT: usize = header::FRAME_COUNT_AT;
        if let Some(field) = self.header.get_mut(COUNT_AT..COUNT_AT + size_of::<u32>()) {
            field.copy_from_slice(&self.count.to_le_bytes());
        }
        let mut output = super::Output::new(self.frames.input());
        output.push(&self.header);
        output.append(self.frames);
        Ok(output)
    }
}

#[cfg(feature = "rewrite")]
impl<'a> super::rewrite::Rewrite<'a> for IvfDemuxer<'a> {
    fn writer(&self, _changes: &super::rewrite::Changes) -> Result<super::rewrite::BoxedWriter<'a>> {
        Ok(Box::new(IvfWriter {
            header: self.header.to_bytes(self.data),
            frames: super::Output::new(self.data),
            count: 0,
        }))
    }

    #[cfg(feature = "repair")]
    fn is_last_damaged(&self) -> bool {
        self.is_last_damaged
    }
}
