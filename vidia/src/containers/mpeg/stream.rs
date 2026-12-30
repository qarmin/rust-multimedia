//! Putting the packets of one track together from the pieces in the file.

use std::{borrow::Cow, collections::VecDeque};

use memchr::memmem;

use super::{
    Piece,
    pes::{self, TIME_RANGE, Times},
};
use crate::{
    codecs::parameters,
    containers::units::{AccessUnit, Cutter, START_CODE, UnitRole, role, unit_start},
    error::{Error, Result},
    limits::Limits,
    media::{AudioCodec, Packet, VideoCodec},
};

/// Largest header of a PES packet.
const MAX_PES_HEADER: usize = pes::PREFIX + 3 + 255;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Video(VideoCodec),
    Audio(AudioCodec),
    Other,
}

/// Where data in the buffer came from.
#[derive(Debug, Clone, Copy)]
struct Mark {
    position: usize,
    offset: u64,
    restart: u64,
    times: Times,
}

/// A packet, and where reading has to start to get it if decoding can start with it.
#[derive(Debug, Clone)]
pub(super) struct Item<'a> {
    pub(super) packet: Packet<'a>,
    pub(super) restart: Option<u64>,
    /// Fewer bytes than its header announced.
    #[cfg(feature = "rewrite")]
    pub(super) is_cut: bool,
}

/// Cuts the data of a video stream into access units.
#[derive(Debug, Clone)]
struct Units {
    codec: VideoCodec,
    cutter: Cutter,
    buffer: Vec<u8>,
    /// Up to here no start code is left to look at.
    scanned: usize,
    marks: VecDeque<Mark>,
    /// Settings to decode with were seen.
    has_begun: bool,
    has_picture: bool,
    /// A unit that may begin an access unit was seen; what is in front of it is the rest of a picture that was cut.
    is_aligned: bool,
}

#[derive(Debug, Clone)]
enum Content {
    Units(Units),
    /// Handed out as it comes, one PES packet at a time.
    Whole {
        buffer: Vec<u8>,
        offset: u64,
        times: Times,
    },
}

#[derive(Debug, Clone)]
pub(super) struct Stream {
    pub(super) id: u32,
    pub(super) kind: Kind,
    /// Size of the picture once its settings were seen.
    pub(super) size: Option<(u32, u32)>,
    content: Content,
    /// First bytes of a PES packet as long as its header is not complete.
    head: Vec<u8>,
    head_offset: u64,
    /// Where the piece with the start of the PES packet is.
    restart: u64,
    has_started: bool,
    /// Number of the stream in the headers of its packets.
    pub(super) pes_stream: Option<u8>,
    /// Bytes that the packet still announces, when it does.
    missing: Option<usize>,
    pub(super) last_time: Option<i64>,
}

pub(super) type Output<'a> = VecDeque<Result<Item<'a>>>;

impl Units {
    fn new(codec: VideoCodec) -> Self {
        Self {
            codec,
            cutter: Cutter::new(codec),
            buffer: Vec::new(),
            scanned: 0,
            marks: VecDeque::new(),
            has_begun: false,
            has_picture: false,
            is_aligned: false,
        }
    }

    fn add(&mut self, data: &[u8], offset: u64, restart: u64, times: Times) {
        self.marks.push_back(Mark {
            position: self.buffer.len(),
            offset,
            restart,
            times,
        });
        self.buffer.extend_from_slice(data);
    }

    /// Where the data at the start of the buffer came from and the time that belongs to it: the last one given up to
    /// there.
    fn take_marks(&mut self) -> (u64, u64, Times) {
        let (mut offset, mut restart) = (0, 0);
        let mut times = Times::default();
        while let Some(mark) = self.marks.front_mut().filter(|mark| mark.position == 0) {
            (offset, restart) = (mark.offset, mark.restart);
            if mark.times.pts.is_some() {
                times = std::mem::take(&mut mark.times);
            }
            if self.marks.get(1).is_none_or(|next| next.position > 0) {
                break;
            }
            self.marks.pop_front();
        }
        (offset, restart, times)
    }

    /// Cuts off the access unit in front of `end`.
    fn cut<'a>(&mut self, track: u32, end: usize, unit: AccessUnit) -> Option<Item<'a>> {
        let (offset, restart, times) = self.take_marks();
        let data = self.take_front(end);
        // a recording may begin anywhere, and nothing can be decoded before the first settings
        self.has_begun |= unit.has_settings;
        self.has_picture |= unit.has_picture;
        (self.has_begun && unit.has_picture).then(|| Item {
            packet: Packet {
                track,
                offset,
                pts: times.pts,
                dts: times.dts,
                key: unit.is_key || unit.has_settings,
                new_config: None,
                data: Cow::Owned(data),
            },
            restart: unit.has_settings.then_some(restart),
            #[cfg(feature = "rewrite")]
            is_cut: false,
        })
    }

    /// Takes the data in front of `end` out of the buffer. Times that nobody took stay with what follows.
    fn take_front(&mut self, end: usize) -> Vec<u8> {
        let rest = self.buffer.split_off(end);
        let data = std::mem::replace(&mut self.buffer, rest);
        // marks in front of the end only matter for the last piece, which goes on behind it
        while self.marks.get(1).is_some_and(|next| next.position <= end) {
            self.marks.pop_front();
        }
        for mark in &mut self.marks {
            if mark.position < end {
                mark.offset += (end - mark.position) as u64;
            }
            mark.position = mark.position.saturating_sub(end);
        }
        self.scanned = self.scanned.saturating_sub(end);
        data
    }

    fn find_size(&self, end: usize, unit: AccessUnit, size: &mut Option<(u32, u32)>) {
        if size.is_none() && unit.has_settings {
            let data = self.buffer.get(..end).unwrap_or_default();
            *size = memmem::find_iter(data, START_CODE).find_map(|start| {
                let unit = data.get(start + START_CODE.len()..)?;
                let end = memmem::find(unit, START_CODE).unwrap_or(unit.len());
                parameters::picture_size(self.codec, unit.get(..end)?)
            });
        }
    }

    /// Hands out all access units that are complete, at the end of the stream also the last one.
    fn drain(&mut self, track: u32, size: &mut Option<(u32, u32)>, is_end: bool, out: &mut Output<'_>) {
        while let Some(found) = memmem::find(self.buffer.get(self.scanned..).unwrap_or_default(), START_CODE) {
            let start = self.scanned + found;
            let head = self.buffer.get(start + START_CODE.len()..).unwrap_or_default();
            if !is_end && head.len() < self.cutter.head_length(head) {
                self.scanned = start;
                return;
            }
            let finished = self.cutter.observe(head);
            self.scanned = start + START_CODE.len();
            if !self.is_aligned && role(self.codec, head) != UnitRole::Other {
                self.is_aligned = true;
                let end = unit_start(self.codec, &self.buffer, start);
                if end > 0 {
                    self.take_front(end);
                }
            }
            if let Some(unit) = finished {
                let end = unit_start(self.codec, &self.buffer, start);
                self.find_size(end, unit, size);
                out.extend(self.cut(track, end, unit).map(Ok));
            }
        }
        // a start code may be cut in two
        self.scanned = self.scanned.max(self.buffer.len().saturating_sub(START_CODE.len() - 1));
        if is_end {
            let unit = self.cutter.finish();
            self.find_size(self.buffer.len(), unit, size);
            out.extend(self.cut(track, self.buffer.len(), unit).map(Ok));
        }
    }
}

impl Stream {
    pub(super) fn new(id: u32, kind: Kind) -> Self {
        Self {
            id,
            kind,
            size: None,
            content: match kind {
                Kind::Video(codec) => Content::Units(Units::new(codec)),
                Kind::Audio(_) | Kind::Other => Content::Whole {
                    buffer: Vec::new(),
                    offset: 0,
                    times: Times::default(),
                },
            },
            head: Vec::new(),
            head_offset: 0,
            restart: 0,
            has_started: false,
            pes_stream: None,
            missing: None,
            last_time: None,
        }
    }

    /// Continues 33 bits so that times never jump by more than half of their range.
    fn unwrap(&mut self, times: Times) -> Times {
        let mut unwrap = |time: Option<i64>| {
            let time = time?;
            let near = self.last_time.unwrap_or(time);
            let time = near + (time - near + TIME_RANGE / 2).rem_euclid(TIME_RANGE) - TIME_RANGE / 2;
            self.last_time = Some(time);
            Some(time)
        };
        let dts = unwrap(times.dts);
        Times {
            dts,
            pts: unwrap(times.pts),
        }
    }

    /// Ends the PES packet before.
    fn finish_packet(&mut self, offset: u64, out: &mut Output<'_>) {
        let is_cut = self.missing.take().is_some_and(|missing| missing > 0);
        if is_cut {
            out.push_back(Err(Error::Truncated {
                what: "PES packet",
                offset,
            }));
        }
        self.head.clear();
        if let Content::Whole { buffer, offset, times } = &mut self.content
            && !buffer.is_empty()
        {
            let packet = Packet {
                track: self.id,
                offset: *offset,
                pts: times.pts,
                dts: times.dts,
                key: true,
                new_config: None,
                data: Cow::Owned(std::mem::take(buffer)),
            };
            out.push_back(Ok(Item {
                packet,
                restart: Some(self.restart),
                #[cfg(feature = "rewrite")]
                is_cut,
            }));
        }
    }

    pub(super) fn add(&mut self, piece: &Piece<'_>, limits: &Limits, out: &mut Output<'_>) {
        let &Piece { data, offset, .. } = piece;
        if piece.is_headless {
            self.finish_packet(offset, out);
            self.has_started = true;
            self.restart = piece.restart;
            self.add_payload(data, offset, Times::default(), limits, out);
            return;
        }
        if !self.has_started && !piece.is_start {
            return;
        }
        if piece.follows_gap && !piece.is_start {
            out.push_back(Err(Error::Malformed {
                what: "PES packet: a part is missing",
                offset,
            }));
        }
        if piece.is_start {
            self.finish_packet(offset, out);
            self.has_started = true;
            self.restart = piece.restart;
            self.head.extend_from_slice(data);
            self.head_offset = offset;
        } else if self.head.is_empty() {
            self.add_payload(data, offset, Times::default(), limits, out);
            return;
        } else {
            self.head.extend_from_slice(data);
        }
        let header = match pes::parse(&self.head, self.head_offset) {
            Ok(Some(header)) => header,
            Ok(None) if self.head.len() < MAX_PES_HEADER => return,
            Ok(None) => {
                self.head.clear();
                return;
            }
            Err(error) => {
                self.head.clear();
                // sections of tables have other starts and are no damage in a stream that never had a packet
                if !matches!(self.kind, Kind::Video(_)) && self.pes_stream.is_none() {
                    return;
                }
                out.push_back(Err(error));
                return;
            }
        };
        let head = std::mem::take(&mut self.head);
        self.pes_stream = Some(header.stream);
        if header.is_scrambled {
            out.push_back(Err(Error::Unsupported("encrypted streams".to_owned())));
        }
        self.missing = (header.length > 0).then(|| (header.length + pes::PREFIX).saturating_sub(header.size));
        let times = self.unwrap(header.times);
        let payload = head.get(header.size..).unwrap_or_default();
        // exact when the header is in the first piece, as it nearly always is
        self.add_payload(payload, self.head_offset + header.size as u64, times, limits, out);
    }

    fn add_payload(&mut self, data: &[u8], offset: u64, times: Times, limits: &Limits, out: &mut Output<'_>) {
        // bytes behind the announced end are padding
        let data = data.get(..self.missing.unwrap_or(data.len())).unwrap_or(data);
        if let Some(missing) = &mut self.missing {
            *missing -= data.len();
        }
        let length = match &mut self.content {
            Content::Units(units) => {
                units.add(data, offset, self.restart, times);
                units.drain(self.id, &mut self.size, false, out);
                units.buffer.len()
            }
            Content::Whole {
                buffer,
                offset: start,
                times: start_times,
            } => {
                if buffer.is_empty() {
                    (*start, *start_times) = (offset, times);
                }
                buffer.extend_from_slice(data);
                buffer.len()
            }
        };
        if length as u64 > limits.max_packet_bytes {
            self.clear();
            out.push_back(Err(Error::LimitExceeded {
                what: "access unit size in bytes",
                limit: limits.max_packet_bytes,
            }));
        }
    }

    /// Hands out what is left at the end of the file.
    pub(super) fn finish(&mut self, offset: u64, out: &mut Output<'_>) {
        self.finish_packet(offset, out);
        if let Content::Units(units) = &mut self.content {
            units.drain(self.id, &mut self.size, true, out);
            if units.has_picture && !units.has_begun {
                out.push_back(Err(Error::Malformed {
                    what: "video stream: no sequence parameters",
                    offset: 0,
                }));
            }
        }
    }

    /// Forgets all data, before reading goes on somewhere else.
    pub(super) fn clear(&mut self) {
        let fresh = Self::new(self.id, self.kind);
        *self = Self {
            size: self.size,
            last_time: self.last_time,
            pes_stream: self.pes_stream,
            ..fresh
        };
    }
}
