//! Files of MPEG audio, layers I to III, such as MP3.

mod info;
#[cfg(feature = "repair")]
mod writer;

use alloc::{boxed::Box, format, vec::Vec};
use core::ops::Range;

use self::info::StreamInfo;
#[cfg(all(feature = "repair", feature = "avi"))]
pub(crate) use self::writer::shortened;
#[cfg(feature = "repair")]
pub(crate) use self::{
    info::{Gapless, told_music},
    writer::MpegWriter,
};
use super::{
    ContainerFormat, Demuxer, foreign_tags,
    format::DETECT_BYTES,
    framed::{Extent, FramedDemuxer, Start, Syntax, Walker, mend},
};
use crate::{
    codecs::mpeg::{
        self,
        header::{FrameHeader, Layer},
    },
    error::{Error, Result},
    input::Input,
    media::{Codec, TimeBase, Track, TrackLabel},
    problem::{Problem, Problems},
    samples::SampleFormat,
};

/// Frames that have to follow each other when a file is recognized.
const SURE_FRAMES: usize = 3;
/// The same for layer I and the free format, which are rare, but whose headers are common in programs, tables and raw sound.
const SURE_RARE_FRAMES: usize = 8;

#[derive(Debug, Clone, Copy)]
pub(crate) struct MpegSyntax {
    /// Length of a frame of the free format without padding, which only the distance of two frames tells.
    free_bytes: Option<usize>,
}

impl MpegSyntax {
    /// Looks at the first frame, at the start of `data`, and the ones behind it.
    fn new(data: &[u8]) -> Self {
        let Some(first) = FrameHeader::parse(data).filter(|header| header.is_free_format()) else {
            return Self { free_bytes: None };
        };
        let is_next = |place: usize| {
            let header = data.get(place..).and_then(FrameHeader::parse);
            header.filter(|header| header.is_same_stream(first))
        };
        let shortest = FrameHeader::BYTES + first.side_info_bytes();
        let free_bytes = (shortest..Self::MAX_FRAME_BYTES).find(|&bytes| {
            let second = bytes + first.padding();
            is_next(second).is_some_and(|header| {
                let third = second + bytes + header.padding();
                third >= data.len() || is_next(third).is_some()
            })
        });
        Self { free_bytes }
    }
}

impl Syntax for MpegSyntax {
    type Header = FrameHeader;

    const HEADER_BYTES: usize = FrameHeader::BYTES;
    const SYNC: u8 = 0xff;
    const MAX_FRAME_BYTES: usize = 1 << 12;

    fn parse(&self, data: &[u8]) -> Option<FrameHeader> {
        FrameHeader::parse(data).filter(|header| header.frame_bytes(self.free_bytes).is_some())
    }

    fn bytes(&self, header: &FrameHeader) -> usize {
        header.frame_bytes(self.free_bytes).unwrap_or(FrameHeader::BYTES)
    }

    fn samples(&self, header: &FrameHeader) -> u32 {
        header.samples()
    }

    fn sample_rate(&self, header: &FrameHeader) -> u32 {
        header.sample_rate()
    }

    fn is_same_stream(&self, first: &FrameHeader, second: &FrameHeader) -> bool {
        first.is_same_stream(*second)
    }

    fn track(&self, header: &FrameHeader) -> Track {
        Track {
            id: 0,
            codec: match header.layer {
                Layer::I => Codec::Mp1,
                Layer::II => Codec::Mp2,
                Layer::III => Codec::Mp3,
            },
            sample_rate: header.sample_rate(),
            channels: header.channels(),
            sample_format: SampleFormat::F32,
            time_base: TimeBase::of_samples(header.sample_rate()),
            samples: None,
            label: TrackLabel::NONE,
            coded_bytes: None,
            codec_config: Vec::new(),
        }
    }
}

/// Finds the first of several frames that follow each other; `data` is the start of a file. A file may begin inside of a frame, or with zeros.
pub(super) fn find_start(data: &[u8]) -> Option<usize> {
    /// Decoding takes time, and no file with sound needs more attempts.
    const MOST_DECODED: usize = 32;
    let is_all = data.len() < DETECT_BYTES;
    let all = data.get(..DETECT_BYTES).unwrap_or(data);
    let mut decoded = 0;
    memchr::memchr_iter(MpegSyntax::SYNC, all).find(|&start| {
        let data = all.get(start..).unwrap_or_default();
        let syntax = MpegSyntax::new(data);
        let Some(first) = syntax.parse(data) else {
            return false;
        };
        // Rows of pictures, tables and raw sound look like these, and hardly any file has them.
        if start > 0 && first.layer != Layer::III && first.is_free_format() {
            return false;
        }
        let is_rare = first.layer == Layer::I || first.is_free_format();
        let wanted = if is_rare { SURE_RARE_FRAMES } else { SURE_FRAMES };
        let mut whole = Vec::with_capacity(wanted);
        let mut rest = data;
        for count in 0..wanted {
            let Some(header) = syntax.parse(rest).filter(|header| header.is_same_stream(first)) else {
                // A short file may have fewer of them, and long frames may not all lie in the data.
                let is_enough = count >= SURE_FRAMES || is_all && (count > 0 && start == 0 || count > 1 && !is_rare);
                if rest.len() < FrameHeader::BYTES && is_enough {
                    break;
                }
                return false;
            };
            let (frame, behind) = rest.split_at_checked(syntax.bytes(&header)).unwrap_or_default();
            whole.extend((!frame.is_empty()).then_some(frame));
            rest = behind;
        }
        if !is_rare {
            return true;
        }
        decoded += 1;
        decoded <= MOST_DECODED && (whole.is_empty() || mpeg::are_real_frames(whole.into_iter()))
    })
}

/// Start of the sound in a file whose first part became zeros.
#[cfg(feature = "repair")]
pub(crate) fn find_behind_zeros(input: &mut Input<'_>) -> Result<Option<u64>> {
    let mut offset = 0;
    loop {
        let data = input.up_to(offset, DETECT_BYTES)?;
        let Some(place) = data.iter().position(|&byte| byte != 0) else {
            if data.len() < DETECT_BYTES {
                return Ok(None);
            }
            offset += data.len() as u64;
            continue;
        };
        offset += place as u64;
        let data = input.up_to(offset, DETECT_BYTES)?;
        return Ok(find_start(data).map(|place| offset + place as u64));
    }
}

pub(super) fn open<'a>(input: Input<'a>, offset: u64) -> Result<Box<dyn Demuxer + 'a>> {
    Ok(Box::new(MpegFile::open(input, offset)?.demuxer))
}

pub(crate) struct MpegFile<'a> {
    pub(crate) demuxer: FramedDemuxer<'a, MpegSyntax>,
    /// Bytes in front of the first frame that are nothing.
    pub(crate) lead: Range<u64>,
    /// The first frame when it has no sound but tells how long the file is.
    pub(crate) description: Option<Description>,
    pub(crate) sound: Range<u64>,
}

pub(crate) struct Description {
    /// With the right header, if the one in the file has a wrong byte.
    pub(crate) frame: Vec<u8>,
    pub(crate) place: Range<u64>,
    pub(crate) gapless: Option<info::Gapless>,
    /// The announced number of frames, when it can be believed.
    pub(crate) frames: Option<u32>,
}

impl<'a> MpegFile<'a> {
    pub(crate) fn open(mut input: Input<'a>, offset: u64) -> Result<Self> {
        let mut problems = Problems::default();
        let data = input.up_to(offset, DETECT_BYTES)?;
        let nothing = || Error::damaged("no frame was found", offset);
        let found = find_start(data).ok_or_else(nothing)?;
        let syntax = MpegSyntax::new(data.get(found..).unwrap_or_default());
        let header = data
            .get(found..)
            .and_then(|data| syntax.parse(data))
            .ok_or_else(nothing)?;
        let start = Start::new(&syntax, data, found, header);
        let Start {
            mut place,
            header: first,
            mended,
        } = without_blank(
            with_length_of_description(&syntax, start, data, found),
            data,
            found,
            header,
        );
        let first_bytes = syntax.bytes(&first);
        let mut frame = mended.as_deref().or_else(|| data.get(place..place + first_bytes));
        let mut info = frame.and_then(StreamInfo::parse);
        let is_torn = place < found && found < first_bytes;
        let mut is_description_damaged = is_torn && frame.is_none() || info.is_some() && mended.is_some();
        if info.is_some() && is_torn {
            // Bytes are missing in the description, so its numbers cannot be believed, and it is no sound that could be missed. A whole one may follow.
            is_description_damaged = true;
            (place, frame) = (found, data.get(found..found + first_bytes));
            info = frame.and_then(StreamInfo::parse);
        }
        let before = data.get(..place).unwrap_or_default();
        let is_piece_of_frame = place < first_bytes.max(MpegSyntax::LONGEST_USUAL_FRAME);
        if is_description_damaged || !is_piece_of_frame && before.iter().any(|&byte| byte != 0) {
            let error = Error::damaged(format!("the first {found} bytes are no frame"), offset);
            problems.push(Problem::of_container(&error));
        }
        let description_frame = frame.filter(|_| info.is_some()).map(<[u8]>::to_vec);
        let mut start = offset + place as u64;
        let lead = offset..start;
        let end = foreign_tags::trailing_start(&mut input)?.max(start);
        let mut extent = Extent::default();
        let mut description = None;
        if let Some((info, frame)) = info.zip(description_frame) {
            // Of a stream only the description tells the length.
            let bytes = if end == u64::MAX { 0 } else { end - start };
            extent = extent_of(&info, first, bytes);
            let sound = start + first_bytes as u64;
            description = Some(Description {
                frame,
                place: start..sound,
                gapless: info.gapless,
                frames: info.frames.filter(|_| extent.samples.is_some()),
            });
            start = sound;
        }
        let walker = Walker::new(syntax, first, end);
        let format = (ContainerFormat::Mpeg, walker);
        Ok(Self {
            demuxer: FramedDemuxer::new(input, format, (start, first), extent, problems)?,
            lead,
            description,
            sound: start..end,
        })
    }
}

/// The wrong byte in the header of a description may also make it shorter than it is.
fn with_length_of_description(
    syntax: &MpegSyntax,
    start: Start<FrameHeader>,
    data: &[u8],
    found: usize,
) -> Start<FrameHeader> {
    let is_too_short = start.place == 0 && start.mended.is_none() && syntax.bytes(&start.header) < found;
    let frame = data.get(..found).filter(|_| is_too_short).unwrap_or_default();
    let is_filled_up = frame
        .get(StreamInfo::most_bytes(start.header)..)
        .is_some_and(|rest| rest.iter().all(|&byte| byte == 0));
    if !is_filled_up || StreamInfo::parse(frame).is_none() {
        return start;
    }
    match mend(syntax, &start.header, data, found, &[]) {
        Some((header, frame)) => Start {
            header,
            mended: Some(frame),
            ..start
        },
        None => start,
    }
}

/// Some encoders leave room for a description that they never write: a header with nothing but zeros up to the first real frame.
fn without_blank(start: Start<FrameHeader>, data: &[u8], found: usize, header: FrameHeader) -> Start<FrameHeader> {
    let blank = data.get(FrameHeader::BYTES..found).unwrap_or_default();
    let is_blank = start.place == 0 && start.mended.is_none() && blank.iter().all(|&byte| byte == 0);
    if found == 0 || !is_blank {
        return start;
    }
    Start {
        place: found,
        header,
        mended: None,
    }
}

/// The announced length is only believed when the file does not have more bytes than announced, as files do that were put together.
fn extent_of(info: &StreamInfo, first: FrameHeader, bytes: u64) -> Extent {
    /// Frames by which encoders are wrong.
    const TOLERANCE: u64 = 2 * MpegSyntax::LONGEST_USUAL_FRAME as u64;
    let delay = info.gapless.map_or(0, info::Gapless::start);
    let padding = info.gapless.map_or(0, info::Gapless::end);
    let is_whole = info
        .bytes
        .is_none_or(|announced| bytes <= u64::from(announced) + TOLERANCE);
    let samples = info.frames.filter(|&frames| frames > 0 && is_whole).map(|frames| {
        let all = u64::from(frames) * u64::from(first.samples());
        all.saturating_sub(u64::from(delay) + u64::from(padding))
    });
    Extent {
        delay,
        samples,
        padding,
    }
}

impl MpegSyntax {
    /// Of layer III with 320 kbit/s at 32 kHz.
    const LONGEST_USUAL_FRAME: usize = 1441;
}
