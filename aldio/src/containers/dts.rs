//! Files of nothing but frames of DTS, with or without the extensions of DTS-HD behind each of them. Only their headers are read: they tell the length and the format, but the sound is not decoded.

pub(super) mod chunks;

use alloc::{boxed::Box, vec::Vec};
use core::ops::Range;

use super::{
    ContainerFormat, Demuxer, foreign_tags,
    format::DETECT_BYTES,
    framed::{Extent, FramedDemuxer, Start, Syntax, Walker},
    swapped::{self, Swapped},
};
use crate::{
    error::{Error, Result},
    input::Input,
    media::{Codec, CodecId, TimeBase, Track, TrackLabel},
    problem::Problems,
    samples::{Channels, SampleFormat, Speakers},
};

const SYNC: [u8; 4] = [0x7f, 0xfe, 0x80, 0x01];
/// Begins what follows a frame of the core in DTS-HD.
const EXTENSION_SYNC: [u8; 4] = [0x64, 0x58, 0x20, 0x25];
/// Frames that have to follow each other when a file is recognized.
const SURE_FRAMES: usize = 3;
/// Samples of one channel in a block.
const BLOCK_SAMPLES: u32 = 32;

/// The part of the header of a frame that tells how to go on. Rate and channels are those of the core, which every decoder plays; extensions inside of the frame may add a channel in the back or higher frequencies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FrameHeader {
    /// Of one channel.
    samples: u32,
    /// Of the core and of the extensions behind it.
    bytes: usize,
    arrangement: u32,
    sample_rate: u32,
    has_low_frequencies: bool,
}

impl FrameHeader {
    const BYTES: usize = 12;
    /// The core has at most 16 KiB. Extensions could tell up to 1 MiB, but Blu-ray allows 33 KB for 512 samples.
    const MOST_FRAME_BYTES: usize = 1 << 17;

    /// Returns `None` for values that the format does not allow. `data` has to reach into what follows the frame, otherwise extensions are missed.
    fn parse(data: &[u8]) -> Option<Self> {
        const MOST_EXTENSIONS: usize = 4;
        let mut header = Self::parse_core(data)?;
        for _ in 0..MOST_EXTENSIONS {
            let Some(bytes) = data.get(header.bytes..).and_then(extension_bytes) else {
                break;
            };
            header.bytes += bytes;
        }
        (header.bytes <= Self::MOST_FRAME_BYTES).then_some(header)
    }

    fn parse_core(data: &[u8]) -> Option<Self> {
        const NORMAL_DEFICIT: u32 = 31;
        const LEAST_BLOCKS: u32 = 6;
        const LEAST_BYTES: usize = 96;
        const LAST_RATE: u32 = 24;
        const OPEN_RATE: u32 = 29;
        /// The others are left to the users of the format.
        const LAST_ARRANGEMENT: u32 = 15;
        const FLAGS_BEHIND_RATE: u32 = 4;
        const EXTENSION_BITS: u32 = 5;
        let fields = u64::from_be_bytes(*data.strip_prefix(&SYNC)?.first_chunk()?);
        let mut left = u64::BITS;
        let mut take = |bits: u32| {
            left -= bits;
            (fields >> left) as u32 & ((1 << bits) - 1)
        };
        let is_normal = take(1) == 1;
        let deficit = take(5);
        let _has_checksum = take(1);
        let blocks = take(7) + 1;
        let bytes = take(14) as usize + 1;
        let arrangement = take(6);
        let sample_rate = sample_rate(take(4))?;
        let bit_rate = take(5);
        let is_reserved_bit_set = take(1) == 1;
        take(FLAGS_BEHIND_RATE);
        take(EXTENSION_BITS);
        let low_frequencies = take(2);
        let is_length_right = if is_normal {
            deficit == NORMAL_DEFICIT && matches!(blocks, 8 | 16 | 32 | 64 | 128)
        } else {
            blocks >= LEAST_BLOCKS
        };
        // The last frame may end inside of a block.
        let rest = if is_normal { 0 } else { deficit + 1 };
        let is_right = is_length_right
            && bytes >= LEAST_BYTES
            && matches!(bit_rate, 0..=LAST_RATE | OPEN_RATE)
            && !is_reserved_bit_set
            && low_frequencies < 3
            && arrangement <= LAST_ARRANGEMENT;
        is_right.then_some(Self {
            samples: blocks * BLOCK_SAMPLES + rest,
            bytes,
            arrangement,
            sample_rate,
            has_low_frequencies: low_frequencies > 0,
        })
    }

    fn is_same_stream(&self, other: &Self) -> bool {
        (self.arrangement, self.sample_rate, self.has_low_frequencies)
            == (other.arrangement, other.sample_rate, other.has_low_frequencies)
    }

    fn channels(&self) -> Channels {
        /// Channels and loudspeakers of each arrangement; no loudspeakers where one has no place of its own here.
        const ARRANGEMENTS: [(u16, u32); 16] = [
            (1, 0x4),
            (2, 0x3),
            (2, 0x3),
            (2, 0x3),
            (2, 0x3),
            (3, 0x7),
            (3, 0x103),
            (4, 0x107),
            (4, 0x603),
            (5, 0x607),
            (6, 0x6c3),
            (6, 0),
            (6, 0x137),
            (7, 0x6c7),
            (8, 0),
            (8, 0x7c7),
        ];
        let (count, mask) = ARRANGEMENTS.get(self.arrangement as usize).copied().unwrap_or_default();
        let low = u16::from(self.has_low_frequencies);
        let low_mask = if low > 0 && mask > 0 {
            Speakers::LOW_FREQUENCY.mask()
        } else {
            0
        };
        Channels::with_mask(count + low, mask | low_mask)
    }
}

/// Length of the extension at the start of `data`, from the first fields of its header.
fn extension_bytes(data: &[u8]) -> Option<usize> {
    const FIELDS_BYTES: usize = 6;
    /// Bits of the user and the number of the extension.
    const SKIPPED_BITS: u32 = 10;
    let fields: &[u8; FIELDS_BYTES] = data.strip_prefix(&EXTENSION_SYNC)?.first_chunk()?;
    let fields = fields.iter().fold(0, |all, &byte| all << 8 | u64::from(byte));
    let mut left = u8::BITS * FIELDS_BYTES as u32 - SKIPPED_BITS;
    let mut take = |bits: u32| {
        left -= bits;
        (fields >> left) as usize & ((1 << bits) - 1)
    };
    let is_long = take(1) == 1;
    let (header_bits, bits) = if is_long { (12, 20) } else { (8, 16) };
    let header_bytes = take(header_bits) + 1;
    let bytes = take(bits) + 1;
    (header_bytes > EXTENSION_SYNC.len() + FIELDS_BYTES && bytes >= header_bytes).then_some(bytes)
}

const fn sample_rate(code: u32) -> Option<u32> {
    Some(match code {
        1 => 8000,
        2 => 16_000,
        3 => 32_000,
        6 => 11_025,
        7 => 22_050,
        8 => 44_100,
        11 => 12_000,
        12 => 24_000,
        13 => 48_000,
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct DtsSyntax;

impl Syntax for DtsSyntax {
    type Header = FrameHeader;

    const HEADER_BYTES: usize = FrameHeader::BYTES;
    const LOOK_BYTES: usize = Self::MAX_FRAME_BYTES + Self::HEADER_BYTES;
    /// Enough for all but the longest frames of DTS-HD.
    const USUAL_BYTES: usize = 1 << 15;
    const SYNC: u8 = SYNC[0];
    const MAX_FRAME_BYTES: usize = FrameHeader::MOST_FRAME_BYTES;
    const IS_NEVER_DECODED: bool = true;

    fn parse(&self, data: &[u8]) -> Option<FrameHeader> {
        FrameHeader::parse(data)
    }

    fn bytes(&self, header: &FrameHeader) -> usize {
        header.bytes
    }

    fn samples(&self, header: &FrameHeader) -> u32 {
        header.samples
    }

    fn sample_rate(&self, header: &FrameHeader) -> u32 {
        header.sample_rate
    }

    fn is_same_stream(&self, first: &FrameHeader, second: &FrameHeader) -> bool {
        first.is_same_stream(second)
    }

    fn track(&self, header: &FrameHeader) -> Track {
        Track {
            id: 0,
            codec: Codec::Other(CodecId::Named("dts")),
            sample_rate: header.sample_rate,
            channels: header.channels(),
            sample_format: SampleFormat::F32,
            time_base: TimeBase::of_samples(header.sample_rate),
            samples: None,
            label: TrackLabel::NONE,
            coded_bytes: None,
            codec_config: Vec::new(),
        }
    }
}

/// Samples of one channel in a frame, and their rate.
#[cfg(all(feature = "repair", feature = "mpegts"))]
pub(super) fn length_of(frame: &[u8]) -> Option<(u64, u32)> {
    FrameHeader::parse(frame).map(|header| (header.samples.into(), header.sample_rate))
}

/// Finds the first of several frames that follow each other; `data` is the start of a file, which may begin inside of a frame.
pub(super) fn find_start(data: &[u8]) -> Option<usize> {
    let is_all = data.len() < DETECT_BYTES;
    memchr::memmem::find_iter(data, &SYNC).find(|&start| {
        let mut data = data.get(start..).unwrap_or_default();
        let Some(first) = FrameHeader::parse(data) else {
            return false;
        };
        if start == 0 {
            // The mark is as long as those of other files, and what follows the frame may be a tag.
            return true;
        }
        for count in 0..SURE_FRAMES {
            let Some(header) = FrameHeader::parse(data).filter(|header| header.is_same_stream(&first)) else {
                // Frames may be longer than what is looked at.
                return !is_all && count > 1 && data.len() < FrameHeader::BYTES;
            };
            data = data.get(header.bytes..).unwrap_or_default();
        }
        true
    })
}

/// Whether a frame begins at a place, with either order of its bytes.
#[cfg(feature = "wav")]
pub(super) fn begins_at(input: &mut Input<'_>, place: u64) -> Result<bool> {
    const SWAPPED_SYNC: [u8; 4] = [SYNC[1], SYNC[0], SYNC[3], SYNC[2]];
    let data = input.up_to(place, FrameHeader::BYTES)?;
    Ok(data.starts_with(&SWAPPED_SYNC) || FrameHeader::parse(data).is_some())
}

/// The start of a file whose words of 16 bits have the other order of bytes, in the usual one.
pub(super) fn in_usual_order(data: &[u8]) -> Option<Vec<u8>> {
    swapped::in_usual_order(data, &SYNC, find_start)
}

pub(super) fn open<'a>(input: Input<'a>, offset: u64) -> Result<Box<dyn Demuxer + 'a>> {
    Ok(Box::new(open_dts(input, offset)?))
}

pub(crate) fn open_dts(mut input: Input<'_>, offset: u64) -> Result<FramedDemuxer<'_, DtsSyntax>> {
    let tail = foreign_tags::trailing_start(&mut input)?;
    open_frames(input, ContainerFormat::Dts, offset..tail, Problems::default())
}

/// `sound` is where the frames lie. It may begin inside of one.
fn open_frames(
    mut input: Input<'_>,
    format: ContainerFormat,
    sound: Range<u64>,
    problems: Problems,
) -> Result<FramedDemuxer<'_, DtsSyntax>> {
    let (offset, tail) = (sound.start, sound.end);
    let data = input.up_to(offset, DETECT_BYTES)?;
    if find_start(data).is_none() && in_usual_order(data).is_some() {
        input = Swapped::input(input, offset..tail);
    }
    let most = DETECT_BYTES + FrameHeader::MOST_FRAME_BYTES;
    let here = usize::try_from(tail.saturating_sub(offset)).unwrap_or(most);
    let data = input.up_to(offset, most.min(here))?;
    if data.starts_with(&EXTENSION_SYNC) {
        return Err(Error::unsupported("DTS-HD without a core"));
    }
    let nothing = || Error::damaged("no frame was found", offset);
    let near = data.get(..DETECT_BYTES).unwrap_or(data);
    // Of long frames only one may begin so near to a start inside of another one.
    let place = find_start(near).or_else(|| find_start(data)).ok_or_else(nothing)?;
    let found = data.get(place..).and_then(FrameHeader::parse).ok_or_else(nothing)?;
    let Start {
        place, header: first, ..
    } = Start::new(&DtsSyntax, data, place, found);
    let start = offset + place as u64;
    let walker = Walker::new(DtsSyntax, first, tail.max(start));
    FramedDemuxer::new(input, (format, walker), (start, first), Extent::default(), problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Starts of frames of real files.
    const SURROUND: &[u8] = b"\x7f\xfe\x80\x01\xfc\x3c\x7d\xb2\x77\x00\x1d\x3b";
    const FOUR_CHANNELS: &[u8] = b"\x7f\xfe\x80\x01\xfc\x3c\x7d\xb1\xf7\x00\x09\x3b";

    #[test]
    fn headers_are_read() {
        let header = FrameHeader::parse(SURROUND).unwrap();
        assert_eq!((header.samples, header.bytes, header.sample_rate), (512, 2012, 48_000));
        assert_eq!(header.channels(), Channels::with_mask(6, 0x60f));
        let header = FrameHeader::parse(FOUR_CHANNELS).unwrap();
        assert_eq!((header.samples, header.bytes, header.sample_rate), (512, 2012, 48_000));
        assert_eq!(header.channels(), Channels::with_mask(4, 0x107));
        assert!(FrameHeader::parse(&SURROUND[..11]).is_none());
    }

    #[test]
    fn frames_have_to_follow_each_other() {
        let frame = [SURROUND, &[0; 2000]].concat();
        assert_eq!(find_start(&frame.repeat(5)), Some(0));
        assert_eq!(find_start(&frame.repeat(2)), Some(0));
        assert_eq!(find_start(&[&frame[1000..], &frame.repeat(5)[..]].concat()), Some(1012));
    }

    #[test]
    fn extensions_belong_to_the_frame_in_front_of_them() {
        /// Of a real file: a header of 32 bytes in front of 56 others.
        const FIELDS: [u8; 6] = [0, 0x03, 0xe0, 0x0a, 0xe0, 0];
        let frame = [SURROUND, &[0; 2000]].concat();
        let extension = [&EXTENSION_SYNC[..], &FIELDS, &[0; 78]].concat();
        assert_eq!(extension_bytes(&extension), Some(88));
        let long = [&frame[..], &extension].concat();
        assert_eq!(FrameHeader::parse(&long).unwrap().bytes, long.len());
        assert_eq!(find_start(&long.repeat(5)), Some(0));
        assert_eq!(find_start(&[&long[1000..], &long.repeat(5)[..]].concat()), Some(1100));
        // Shorter than its own header.
        let wrong = [&EXTENSION_SYNC[..], &[0, 0x03, 0xe0, 0x01, 0xe0, 0]].concat();
        assert_eq!(extension_bytes(&wrong), None);
        assert_eq!(extension_bytes(&extension[..9]), None);
    }
}
