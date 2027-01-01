//! MP4 files that lost their movie box and hold MPEG-4 part 2 or H.263, whose pictures begin with a start code but do not tell where they
//! end. They are decoded one after another, and what is left behind the last macroblock is sound.

use std::ops::Range;

use super::{Reference, RepairOptions, is_mp4, new_index::Rebuilt, reference::with_codec};
use crate::{
    codecs::{parameters, rate::rate_of_times},
    containers::mp4::bare::{BareDemuxer, BareSample, SampleEntry},
    decoders::{common::VideoDecoder, mpeg4},
    error::{Error, Result},
    media::{Orientation, Packet, TimeBase, VideoCodec, VideoTrack},
    search::occurrences,
};

const DEFAULT_FRAME_TIME: TimeBase = TimeBase::new(1, 25);
const PICTURE_OF_MPEG4: &[u8] = &[0, 0, 1, 0xB6];
/// The start code with the upper bits of the time.
const PICTURES_OF_H263: [&[u8]; 4] = [&[0, 0, 0x80], &[0, 0, 0x81], &[0, 0, 0x82], &[0, 0, 0x83]];
const LEAST_PICTURES: usize = 5;
/// Of a hundred, that have to decode up to their end.
const LEAST_WHOLE: usize = 50;
const HUNDRED: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Mpeg4,
    H263,
}

struct Found {
    samples: Vec<BareSample>,
    size: (u32, u32),
    /// Pictures that decode up to their end.
    whole: usize,
}

/// Finds the pictures.
pub(super) fn open<'a>(data: &'a [u8], options: &RepairOptions) -> Result<Option<Rebuilt<'a>>> {
    if !is_mp4(data) {
        return Ok(None);
    }
    for kind in [Kind::Mpeg4, Kind::H263] {
        let marks = kind.marks(data, options);
        options.control.check()?;
        if marks.len() < LEAST_PICTURES {
            continue;
        }
        let Some((config, found)) = best(kind, data, &marks, options)? else {
            continue;
        };
        let known = kind.frame_time(data, &config, &found.samples);
        let mut fitting = with_codec(&options.references, kind.codec(), found.size);
        let has_config = |place: &usize| {
            let reference = options.references.get(*place);
            reference.is_some_and(|reference| reference.config == config)
        };
        if fitting.iter().any(has_config) {
            fitting.retain(has_config);
        }
        let video = VideoTrack {
            codec: kind.codec(),
            width: found.size.0,
            height: found.size.1,
            orientation: Orientation::UPRIGHT,
            pixel_aspect: None,
            color: Default::default(),
            hdr: Default::default(),
            scanning: None,
        };
        let frame_time = known.unwrap_or(DEFAULT_FRAME_TIME);
        let demuxer = BareDemuxer::new(data, video, kind.entry(), config, frame_time, found.samples);
        return Ok(Some(Rebuilt {
            demuxer,
            is_rate_known: known.is_some(),
            has_guessed_settings: false,
            fitting,
        }));
    }
    Ok(None)
}

/// The headers of the stream, or of the reference with which most pictures are whole, and the pictures.
fn best(kind: Kind, data: &[u8], marks: &[usize], options: &RepairOptions) -> Result<Option<(Vec<u8>, Found)>> {
    if let Some(config) = kind.config(data) {
        return Ok(pictures(kind, data, marks, &config, options)?.map(|found| (config, found)));
    }
    let mut tried: Vec<&[u8]> = Vec::new();
    let mut best: Option<(Vec<u8>, Found)> = None;
    for Reference { video, config, .. } in &options.references {
        if video.codec != kind.codec() || tried.contains(&config.as_slice()) {
            continue;
        }
        tried.push(config);
        let found = pictures(kind, data, marks, config, options)?;
        let most = best.as_ref().map_or(0, |(_, best)| best.whole);
        if let Some(found) = found.filter(|found| found.whole > most) {
            best = Some((config.clone(), found));
        }
    }
    Ok(best)
}

impl Kind {
    const fn codec(self) -> VideoCodec {
        match self {
            Self::Mpeg4 => VideoCodec::Mpeg4Part2,
            Self::H263 => VideoCodec::H263,
        }
    }

    const fn entry(self) -> SampleEntry {
        match self {
            Self::Mpeg4 => SampleEntry::Mpeg4,
            Self::H263 => SampleEntry::H263,
        }
    }

    /// Where pictures begin.
    fn marks(self, data: &[u8], options: &RepairOptions) -> Vec<usize> {
        let cancel = options.control.flag();
        match self {
            Self::Mpeg4 => occurrences(data, 0, PICTURE_OF_MPEG4, cancel).collect(),
            Self::H263 => {
                let is_start = |place: &usize| {
                    data.get(*place..)
                        .is_some_and(|rest| temporal_reference(rest).is_some())
                };
                let mut places = Vec::new();
                for mark in PICTURES_OF_H263 {
                    places.extend(occurrences(data, 0, mark, cancel).filter(is_start));
                }
                places.sort_unstable();
                places
            }
        }
    }

    /// The headers of the layer in the stream. H.263 has none.
    fn config(self, data: &[u8]) -> Option<Vec<u8>> {
        const SEQUENCE: &[u8] = &[0, 0, 1, 0xB0];
        const OBJECT: &[u8] = &[0, 0, 1, 0];
        /// Of the headers, with what programs write about themselves.
        const LONGEST: usize = 1 << 12;
        if self == Self::H263 {
            return Some(Vec::new());
        }
        let headers = parameters::header_finder(VideoCodec::Mpeg4Part2)?;
        let own = [SEQUENCE, OBJECT].into_iter().find_map(|mark| {
            let place = memchr::memmem::find(data, mark)?;
            let rest = data.get(place..)?;
            headers(rest.get(..LONGEST).unwrap_or(rest))
        });
        own.map(<[u8]>::to_vec)
    }

    fn frame_time(self, data: &[u8], config: &[u8], samples: &[BareSample]) -> Option<TimeBase> {
        /// Enough to tell the rate.
        const LOOKED_AT: usize = 100;
        /// Of the clock of H.263, 1001 thirty-thousandths of a second.
        const TICKS: u64 = 3003;
        const TICKS_A_SECOND: u32 = 90_000;
        let bytes = |sample: &BareSample| data.get(sample.range.clone()).unwrap_or_default();
        match self {
            Self::Mpeg4 => {
                let mut stream = config.to_vec();
                for sample in samples.iter().take(LOOKED_AT) {
                    stream.extend_from_slice(bytes(sample));
                }
                let (rate, per) = rate_of_times(&stream)?;
                Some(TimeBase::new(per, rate))
            }
            Self::H263 => {
                let times: Vec<u8> = samples
                    .iter()
                    .filter_map(|sample| temporal_reference(bytes(sample)))
                    .collect();
                let steps = times.iter().zip(times.iter().skip(1));
                let steps: Vec<u64> = steps.map(|(time, next)| next.wrapping_sub(*time).into()).collect();
                let step = TICKS * steps.iter().sum::<u64>() / (steps.len() as u64).max(1);
                let step = u32::try_from(step).ok().filter(|&step| step > 0)?;
                Some(TimeBase::new(step, TICKS_A_SECOND))
            }
        }
    }
}

/// The number of a picture of H.263 in time when its header begins here, ITU-T H.263 section 5.1.
fn temporal_reference(data: &[u8]) -> Option<u8> {
    const FORBIDDEN_FORMATS: [u8; 2] = [0, 6];
    // marker, zero, then no split screen, no document camera and no release of a frozen picture
    let &[0, 0, high @ 0x80..=0x83, low, kind, ..] = data else {
        return None;
    };
    let is_header = low & 3 == 2 && kind >> 5 == 0 && !FORBIDDEN_FORMATS.contains(&(kind >> 2 & 7));
    is_header.then_some(high << 6 | low >> 2)
}

fn pictures(kind: Kind, data: &[u8], marks: &[usize], config: &[u8], options: &RepairOptions) -> Result<Option<Found>> {
    let limits = options.limits;
    // the marks of another codec stand there by chance, and nothing that was read from them is an error of the file
    let Ok(mut decoder) = mpeg4::Mpeg4Decoder::new(config, (0, 0), limits) else {
        return Ok(None);
    };
    decoder.only_check();
    let most = usize::try_from(limits.max_packet_bytes).unwrap_or(usize::MAX);
    let mut samples: Vec<BareSample> = Vec::new();
    let mut size = None;
    let mut whole = 0;
    let mut free = 0;
    for (index, &mark) in marks.iter().enumerate() {
        options.control.check()?;
        if mark < free {
            continue;
        }
        let start = if kind == Kind::Mpeg4 {
            with_headers(data, free..mark)
        } else {
            mark
        };
        let next = marks.get(index + 1).copied().unwrap_or(data.len());
        let range = start..next.min(start.saturating_add(most));
        let bytes = data.get(range.clone()).unwrap_or_default();
        let is_key = mpeg4::starts_with_key_frame(bytes);
        if samples.is_empty() && !is_key {
            continue;
        }
        let packet = Packet {
            track: 1,
            offset: start as u64,
            pts: None,
            dts: None,
            key: is_key,
            new_config: None,
            data: bytes.into(),
        };
        // sound behind the picture is an error as well, so only the end counts
        match decoder.send(&packet) {
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(Error::LimitExceeded { .. }) => return Ok(None),
            _ => {}
        }
        while let Some(frame) = decoder.receive() {
            size = size.or(Some((frame.width, frame.height)));
        }
        let end = decoder.end_of_picture().and_then(|end| usize::try_from(end).ok());
        whole += usize::from(end.is_some());
        let range = start..end.map_or(range.end, |end| end.min(range.end));
        free = range.end;
        samples.push(BareSample {
            range,
            key: is_key,
            rank: None,
        });
    }
    if decoder.flush().is_err() {
        options.control.check()?;
        return Ok(None);
    }
    let last = decoder.receive().map(|frame| (frame.width, frame.height));
    let is_right = samples.len() >= LEAST_PICTURES && whole * HUNDRED >= samples.len() * LEAST_WHOLE;
    let Some(size) = size.or(last).filter(|_| is_right) else {
        return Ok(None);
    };
    rank(&mut samples, data);
    Ok(Some(Found { samples, size, whole }))
}

/// The first header behind the last picture, as headers and pictures share a sample.
fn with_headers(data: &[u8], between: Range<usize>) -> usize {
    const PREFIX: &[u8] = &[0, 0, 1];
    let end = between.end;
    let part = data.get(between.clone()).unwrap_or_default();
    let mut starts = memchr::memmem::find_iter(part, PREFIX);
    let header = starts.find(|start| {
        matches!(
            part.get(start + PREFIX.len()),
            Some(0..=0x2F | 0xB0 | 0xB2 | 0xB3 | 0xB5)
        )
    });
    header.map_or(end, |start| between.start + start)
}

/// A picture that others refer to is shown when the next such one is decoded.
fn rank(samples: &mut [BareSample], data: &[u8]) {
    let mut waiting: Option<usize> = None;
    let mut next = 0;
    let mut ranks = vec![0; samples.len()];
    let mut show = |index: usize| {
        if let Some(rank) = ranks.get_mut(index) {
            *rank = next;
            next += 1;
        }
    };
    for (index, sample) in samples.iter().enumerate() {
        let bytes = data.get(sample.range.clone()).unwrap_or_default();
        if mpeg4::is_bidirectional(bytes) {
            show(index);
        } else if let Some(before) = waiting.replace(index) {
            show(before);
        }
    }
    waiting.into_iter().for_each(show);
    for (sample, rank) in samples.iter_mut().zip(ranks) {
        sample.rank = Some(rank);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_of_h263_tell_the_time() {
        // number 5, a key picture of 176x144
        assert_eq!(temporal_reference(&[0, 0, 0x80, 5 << 2 | 2, 2 << 2]), Some(5));
        assert_eq!(temporal_reference(&[0, 0, 0x83, 0xFE, 2 << 2]), Some(255));
        assert_eq!(temporal_reference(&[0, 0, 0x80, 5 << 2, 2 << 2]), None);
        assert_eq!(temporal_reference(&[0, 0, 0x80, 5 << 2 | 2, 6 << 2]), None);
    }

    #[test]
    fn pictures_begin_with_the_headers_in_front_of_them() {
        let data = [9, 9, 0, 0, 1, 0xB3, 1, 2, 0, 0, 1, 0xB6];
        assert_eq!(with_headers(&data, 0..8), 2);
        assert_eq!(with_headers(&data, 6..8), 8);
    }
}
