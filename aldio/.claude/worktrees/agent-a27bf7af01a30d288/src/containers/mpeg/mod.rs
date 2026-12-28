//! Files of MPEG audio, layers I to III, such as MP3.

mod info;
#[cfg(feature = "repair")]
mod writer;

use std::ops::Range;

use self::info::StreamInfo;
#[cfg(feature = "repair")]
pub(crate) use self::{info::Gapless, writer::MpegWriter};
use super::{
    ContainerFormat, Demuxer, foreign_tags,
    format::DETECT_BYTES,
    framed::{Extent, FramedDemuxer, Syntax, Walker},
};
use crate::{
    codecs::mpeg::{
        self,
        header::{FrameHeader, Layer},
    },
    error::{Error, Result},
    input::Input,
    media::{Codec, TimeBase, Track},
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
        // Rows of pictures and tables look like these, and hardly any file has them.
        if start > 0 && first.layer == Layer::I && first.is_free_format() {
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
        let place = find_start(data).ok_or_else(nothing)?;
        let (before, data) = data.split_at_checked(place).unwrap_or((data, &[]));
        let syntax = MpegSyntax::new(data);
        let first = syntax.parse(data).ok_or_else(nothing)?;
        let first_bytes = syntax.bytes(&first);
        // A cut file begins anywhere, but not with a header whose frame is not whole.
        let is_broken_frame = syntax.parse(before).is_some_and(|header| header.is_same_stream(first));
        let is_piece_of_frame = !is_broken_frame && place < first_bytes.max(MpegSyntax::LONGEST_USUAL_FRAME);
        if !is_piece_of_frame && before.iter().any(|&byte| byte != 0) {
            let error = Error::damaged(format!("the first {place} bytes are no frame"), offset);
            problems.push(Problem::of_container(&error));
        }
        let info = data.get(..first_bytes).and_then(StreamInfo::parse);
        let mut start = offset + place as u64;
        let lead = offset..start;
        let end = foreign_tags::trailing_start(&mut input)?.max(start);
        let mut extent = Extent::default();
        let mut description = None;
        if let Some(info) = info {
            extent = extent_of(&info, first, end - start);
            let sound = start + first_bytes as u64;
            description = Some(Description {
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

/// The announced length is only believed when the file does not have more bytes than announced, as files do that were put together.
fn extent_of(info: &StreamInfo, first: FrameHeader, bytes: u64) -> Extent {
    /// Frames by which encoders are wrong.
    const TOLERANCE: u64 = 2 * MpegSyntax::LONGEST_USUAL_FRAME as u64;
    let delay = info.gapless.map_or(0, info::Gapless::start);
    let is_whole = info
        .bytes
        .is_none_or(|announced| bytes <= u64::from(announced) + TOLERANCE);
    let samples = info.frames.filter(|&frames| frames > 0 && is_whole).map(|frames| {
        let all = u64::from(frames) * u64::from(first.samples());
        let end = info.gapless.map_or(0, info::Gapless::end);
        all.saturating_sub(u64::from(delay) + u64::from(end))
    });
    Extent { delay, samples }
}

impl MpegSyntax {
    /// Of layer III with 320 kbit/s at 32 kHz.
    const LONGEST_USUAL_FRAME: usize = 1441;
}
