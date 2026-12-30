//! MP4 files that lost their movie box and whose pictures are all whole ones that tell their own size: `ProRes`, `DNxHD` and Motion JPEG.

use std::{collections::BTreeMap, ops::Range};

use super::{Reference, RepairOptions};
use crate::{
    containers::mp4::bare::{BareDemuxer, BareSample, SampleEntry},
    error::Result,
    media::{Orientation, Scanning, TimeBase, VideoCodec, VideoTrack},
    search::occurrences,
};

const DEFAULT_FRAME_TIME: TimeBase = TimeBase::new(1, 25);

/// What a picture says about itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Shape {
    width: u32,
    height: u32,
    entry: SampleEntry,
    lines: Lines,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Lines {
    Unknown,
    Progressive,
    TopFirst,
    BottomFirst,
}

impl Lines {
    const fn scanning(self) -> Option<Scanning> {
        match self {
            Self::Unknown => None,
            Self::Progressive => Some(Scanning::Progressive),
            Self::TopFirst => Some(Scanning::Interlaced { top_first: Some(true) }),
            Self::BottomFirst => Some(Scanning::Interlaced { top_first: Some(false) }),
        }
    }
}

struct Picture {
    range: Range<usize>,
    shape: Shape,
    frame_time: Option<TimeBase>,
}

/// Finds the pictures when enough of the file consists of them, and whether their rate is known.
pub(super) fn open<'a>(data: &'a [u8], options: &RepairOptions) -> Result<Option<(BareDemuxer<'a>, bool)>> {
    /// Of the file; the rest may be sound that is not coded.
    const LEAST_PART: usize = 4;
    const LEAST_PICTURES: usize = 2;
    for &(codec, search) in SEARCHES {
        if codec == VideoCodec::Mjpeg && !is_mp4(data) {
            continue;
        }
        let pictures = of_one_shape(search(data, options));
        options.control.check()?;
        let bytes: usize = pictures.iter().map(|picture| picture.range.len()).sum();
        if pictures.len() < LEAST_PICTURES || bytes < data.len() / LEAST_PART {
            continue;
        }
        let Some(first) = pictures.first() else { continue };
        let shape = first.shape;
        let given = options.reference.as_ref().filter(|reference| reference.codec == codec);
        let given = given.map(|Reference { frame_time, .. }| *frame_time);
        let known = first.frame_time.or(given);
        let frame_time = known.unwrap_or(DEFAULT_FRAME_TIME);
        let video = VideoTrack {
            codec,
            width: shape.width,
            height: shape.height,
            orientation: Orientation::UPRIGHT,
            pixel_aspect: None,
            color: Default::default(),
            hdr: Default::default(),
            scanning: shape.lines.scanning(),
        };
        let samples = (0..).zip(pictures).map(|(rank, picture)| BareSample {
            range: picture.range,
            key: true,
            rank: Some(rank),
        });
        let demuxer = BareDemuxer::new(data, video, shape.entry, Vec::new(), frame_time, samples.collect());
        return Ok(Some((demuxer, known.is_some())));
    }
    Ok(None)
}

type Search = fn(&[u8], &RepairOptions) -> Vec<Picture>;

const SEARCHES: &[(VideoCodec, Search)] = &[
    (VideoCodec::Prores, prores),
    #[cfg(feature = "dnxhd")]
    (VideoCodec::Dnxhd, dnxhd),
    (VideoCodec::Mjpeg, motion_jpeg),
];

/// Places of the pictures in data of a file with this codec.
pub(super) fn find(codec: VideoCodec, data: &[u8], options: &RepairOptions) -> Vec<Range<usize>> {
    let search = SEARCHES.iter().find(|(known, _)| *known == codec);
    let pictures = search.map(|(_, search)| of_one_shape(search(data, options)));
    let pictures = pictures.unwrap_or_default();
    pictures.into_iter().map(|picture| picture.range).collect()
}

/// Only pictures like most others: a preview or bytes that look like a header by chance are something else.
fn of_one_shape(mut pictures: Vec<Picture>) -> Vec<Picture> {
    let mut counts = BTreeMap::<Shape, usize>::new();
    for picture in &pictures {
        *counts.entry(picture.shape).or_default() += 1;
    }
    let usual = counts.into_iter().max_by_key(|&(_, count)| count);
    pictures.retain(|picture| usual.is_some_and(|(shape, _)| shape == picture.shape));
    pictures
}

/// Pictures that begin so many bytes in front of a place with these bytes and do not overlap.
fn found_by(
    data: &[u8],
    mark: &'static [u8],
    in_front: usize,
    options: &RepairOptions,
    picture_at: impl Fn(&[u8]) -> Option<(usize, Shape, Option<TimeBase>)>,
) -> Vec<Picture> {
    let mut pictures: Vec<Picture> = Vec::new();
    for place in occurrences(data, 0, mark, options.control.flag()) {
        let free = pictures.last().map_or(0, |last| last.range.end);
        let Some(start) = place.checked_sub(in_front).filter(|&start| start >= free) else {
            continue;
        };
        let rest = data.get(start..).unwrap_or_default();
        let Some((size, shape, frame_time)) = picture_at(rest) else {
            continue;
        };
        if size <= rest.len() && size as u64 <= options.limits.max_packet_bytes {
            pictures.push(Picture {
                range: start..start + size,
                shape,
                frame_time,
            });
        }
    }
    pictures
}

/// SMPTE RDD 36, sections 5.1 and 5.1.1.
fn prores(data: &[u8], options: &RepairOptions) -> Vec<Picture> {
    if !cfg!(feature = "prores") {
        return Vec::new();
    }
    found_by(data, b"icpf", size_of::<u32>(), options, prores_frame)
}

fn prores_frame(data: &[u8]) -> Option<(usize, Shape, Option<TimeBase>)> {
    const LEAST_HEADER: usize = 20;
    const HIGHEST_VERSION: u8 = 1;
    const FULL_CHROMA: u8 = 3;
    const HALF_CHROMA: u8 = 2;
    /// By `frame_rate_code`, table 4.
    const RATES: [(u32, u32); 11] = [
        (1001, 24_000),
        (1, 24),
        (1, 25),
        (1001, 30_000),
        (1, 30),
        (1, 50),
        (1001, 60_000),
        (1, 60),
        (1, 100),
        (1001, 120_000),
        (1, 120),
    ];
    let size = u32::from_be_bytes(*data.first_chunk()?) as usize;
    let header: &[u8; LEAST_HEADER] = data.get(8..)?.first_chunk()?;
    let &[
        size_high,
        size_low,
        _,
        version,
        _,
        _,
        _,
        _,
        a,
        b,
        c,
        d,
        format,
        rate,
        ..,
    ] = header;
    let header_size = usize::from(u16::from_be_bytes([size_high, size_low]));
    let (width, height) = (u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d]));
    if header_size < LEAST_HEADER || size < 8 + header_size || version > HIGHEST_VERSION || width == 0 || height == 0 {
        return None;
    }
    let shape = Shape {
        width: width.into(),
        height: height.into(),
        // the exact profile is written nowhere else, and decoders do not need it
        entry: match format >> 6 {
            HALF_CHROMA => SampleEntry::Prores422,
            FULL_CHROMA => SampleEntry::Prores4444,
            _ => return None,
        },
        lines: match format >> 2 & 3 {
            0 => Lines::Progressive,
            1 => Lines::TopFirst,
            2 => Lines::BottomFirst,
            _ => return None,
        },
    };
    let rate = usize::from(rate & 0xF).checked_sub(1).and_then(|code| RATES.get(code));
    Some((
        size,
        shape,
        rate.map(|&(numerator, denominator)| TimeBase::new(numerator, denominator)),
    ))
}

/// SMPTE ST 2019-1.
#[cfg(feature = "dnxhd")]
fn dnxhd(data: &[u8], options: &RepairOptions) -> Vec<Picture> {
    use crate::decoders::dnxhd::{COMPRESSION_ID_AT, CodedLines, coded_frame};

    /// The upper bytes of every compression ID.
    const MARK: &[u8] = &[0, 0, 4];
    found_by(data, MARK, COMPRESSION_ID_AT, options, |data| {
        let frame = coded_frame(data)?;
        let shape = Shape {
            width: frame.width,
            height: frame.height,
            entry: if frame.is_of_any_size {
                SampleEntry::Dnxhr
            } else {
                SampleEntry::Dnxhd
            },
            lines: match frame.lines {
                CodedLines::Progressive => Lines::Progressive,
                CodedLines::TopFieldFirst => Lines::TopFirst,
                CodedLines::BottomFieldFirst => Lines::BottomFirst,
                CodedLines::Interlaced => Lines::Unknown,
            },
        };
        Some((frame.size, shape, None))
    })
}

/// Many other files hold photographs.
fn is_mp4(data: &[u8]) -> bool {
    const HEAD: usize = 4096;
    let head = data.get(..HEAD).unwrap_or(data);
    head.windows(4).any(|name| matches!(name, b"ftyp" | b"mdat"))
}

fn motion_jpeg(data: &[u8], options: &RepairOptions) -> Vec<Picture> {
    if !cfg!(feature = "mjpeg") {
        return Vec::new();
    }
    found_by(data, &[0xFF, 0xD8, 0xFF], 0, options, |data| {
        let most = usize::try_from(options.limits.max_packet_bytes).unwrap_or(usize::MAX);
        jpeg(data.get(..most).unwrap_or(data))
    })
}

/// ITU-T T.81, annex B.
fn jpeg(data: &[u8]) -> Option<(usize, Shape, Option<TimeBase>)> {
    const PREFIX: u8 = 0xFF;
    const START: u8 = 0xD8;
    const END: u8 = 0xD9;
    const SCAN: u8 = 0xDA;
    const NOTE: u8 = 0xE1;
    /// Behind four bytes in the note of Motion JPEG A, whose samples hold two fields.
    const TWO_FIELDS: &[u8] = b"mjpg";
    /// Far more than any picture has, in hostile data.
    const MOST_MARKERS: usize = 1000;
    let mut at = 2;
    let mut size = None;
    let mut has_scan = false;
    let mut markers = 0;
    loop {
        markers += 1;
        if markers > MOST_MARKERS {
            return None;
        }
        if *data.get(at)? != PREFIX {
            return None;
        }
        at += data.get(at..)?.iter().take_while(|&&byte| byte == PREFIX).count();
        let marker = *data.get(at)?;
        at += 1;
        match marker {
            END => break,
            0 | START => return None,
            0x01 | 0xD0..=0xD7 => continue,
            _ => {}
        }
        let length = usize::from(u16::from_be_bytes(*data.get(at..)?.first_chunk()?));
        let body = data.get(at + 2..at + length)?;
        match marker {
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => {
                let &[_, a, b, c, d] = body.first_chunk()?;
                size = Some((u16::from_be_bytes([c, d]), u16::from_be_bytes([a, b])));
            }
            NOTE if body.get(4..).is_some_and(|rest| rest.starts_with(TWO_FIELDS)) => return None,
            _ => {}
        }
        at += length;
        if marker == SCAN {
            has_scan = true;
            at += end_of_scan(data.get(at..)?)?;
        }
    }
    let (width, height) = size.filter(|&(width, height)| has_scan && width > 0 && height > 0)?;
    let shape = Shape {
        width: width.into(),
        height: height.into(),
        entry: SampleEntry::Jpeg,
        lines: Lines::Unknown,
    };
    Some((at, shape, None))
}

/// The first marker that is none of those within a scan.
fn end_of_scan(data: &[u8]) -> Option<usize> {
    memchr::memchr_iter(0xFF, data).find(|&place| !matches!(data.get(place + 1), Some(0 | 0xD0..=0xD7 | 0xFF)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_of_prores_tells_its_size_and_rate() {
        let mut frame = [
            &40_u32.to_be_bytes()[..],
            b"icpf",
            &[0, 20, 0, 0],
            b"test",
            &[7, 128, 4, 56],
        ]
        .concat();
        frame.extend([0x84, 0x04, 2, 2, 2, 0, 0, 0]);
        frame.resize(40, 0);
        let (size, shape, frame_time) = prores_frame(&frame).unwrap();
        assert_eq!((size, shape.width, shape.height), (40, 1920, 1080));
        assert_eq!((shape.entry, shape.lines), (SampleEntry::Prores422, Lines::TopFirst));
        assert_eq!(frame_time, Some(TimeBase::new(1001, 30_000)));
        frame[20] = 0x04;
        assert!(prores_frame(&frame).is_none());
    }

    #[test]
    fn a_jpeg_ends_behind_its_scan() {
        let frame = [
            0xFF, 0xD8, 0xFF, 0xE1, 0, 6, 0xFF, 0xD8, 0xFF, 0xD9, 0xFF, 0xC0, 0, 8, 8, 0, 16, 0, 32, 3, 0xFF, 0xDA, 0,
            3, 1, 9, 0xFF, 0, 9, 0xFF, 0xD0, 9, 0xFF, 0xFF, 0xD9,
        ];
        let data = [&frame[..], &[1, 2, 3]].concat();
        let (size, shape, _) = jpeg(&data).unwrap();
        assert_eq!((size, shape.width, shape.height), (frame.len(), 32, 16));
        assert!(jpeg(&frame[..frame.len() - 1]).is_none());
    }
}
