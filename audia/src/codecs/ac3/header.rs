//! The start of a frame: its length and its channels.

use alloc::vec::Vec;

use crate::{
    bits::BitReader,
    samples::{Channels, Speakers},
};

pub(crate) const SYNC: [u8; 2] = [0x0b, 0x77];
/// Samples of one channel in a block.
pub(crate) const BLOCK_SAMPLES: usize = 256;
pub(crate) const MOST_BLOCKS: usize = 6;
/// Channels of one frame without the one for low frequencies.
pub(super) const FULL_CHANNELS: usize = 5;
pub(crate) const MOST_FRAME_BYTES: usize = 1 << 12;

const NEWEST_AC3: u8 = 8;
const OLDEST_ENHANCED: u8 = 11;
const NEWEST_ENHANCED: u8 = 16;
const SAMPLE_RATES: [u32; 3] = [48_000, 44_100, 32_000];

const TOP_CENTER: u32 = 0x800;
const TOP_FRONT_LEFT: u32 = 0x1000;
const TOP_FRONT_CENTER: u32 = 0x2000;
const TOP_FRONT_RIGHT: u32 = 0x4000;
const NOWHERE: u32 = 0;

/// The coded channels of each mode in their order, as bits of [`Speakers`]. The two languages of mode 0 are taken for left and right.
const MODES: [&[u32]; 8] = {
    const LEFT: u32 = Speakers::FRONT_LEFT.mask();
    const RIGHT: u32 = Speakers::FRONT_RIGHT.mask();
    const CENTER: u32 = Speakers::FRONT_CENTER.mask();
    const BACK: u32 = Speakers::BACK_CENTER.mask();
    const SIDE_LEFT: u32 = Speakers::SIDE_LEFT.mask();
    const SIDE_RIGHT: u32 = Speakers::SIDE_RIGHT.mask();
    [
        &[LEFT, RIGHT],
        &[CENTER],
        &[LEFT, RIGHT],
        &[LEFT, CENTER, RIGHT],
        &[LEFT, RIGHT, BACK],
        &[LEFT, CENTER, RIGHT, BACK],
        &[LEFT, RIGHT, SIDE_LEFT, SIDE_RIGHT],
        &[LEFT, CENTER, RIGHT, SIDE_LEFT, SIDE_RIGHT],
    ]
};

/// Table E.1.4, from the highest bit on. A place without a name in the mask of WAV is nowhere.
const PLACES: [&[u32]; 16] = [
    &[Speakers::FRONT_LEFT.mask()],
    &[Speakers::FRONT_CENTER.mask()],
    &[Speakers::FRONT_RIGHT.mask()],
    &[Speakers::SIDE_LEFT.mask()],
    &[Speakers::SIDE_RIGHT.mask()],
    &[
        Speakers::FRONT_LEFT_OF_CENTER.mask(),
        Speakers::FRONT_RIGHT_OF_CENTER.mask(),
    ],
    &[Speakers::BACK_LEFT.mask(), Speakers::BACK_RIGHT.mask()],
    &[Speakers::BACK_CENTER.mask()],
    &[TOP_CENTER],
    &[NOWHERE; 2],
    &[NOWHERE; 2],
    &[TOP_FRONT_LEFT, TOP_FRONT_RIGHT],
    &[TOP_FRONT_CENTER],
    &[NOWHERE; 2],
    &[NOWHERE],
    &[Speakers::LOW_FREQUENCY.mask()],
];

/// What a frame belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stream {
    /// Sound that can be played alone.
    Independent,
    /// More channels for the last independent stream, or other ones in place of its own.
    Dependent,
    /// Sound that was AC-3 before.
    Converted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FrameHeader {
    pub(crate) is_enhanced: bool,
    pub(crate) bytes: usize,
    pub(crate) sample_rate: u32,
    /// Which column of the tables belongs to the sample rate.
    pub(super) rate_code: usize,
    pub(crate) blocks: usize,
    pub(super) mode: u8,
    pub(super) has_low_channel: bool,
    pub(super) stream: Stream,
    pub(super) number: u8,
    /// Places of the channels, when they are not those of the mode.
    pub(super) map: Option<u16>,
    /// Where the fields behind the version of the stream start, in bits.
    pub(super) fields: usize,
}

impl FrameHeader {
    pub(crate) fn has_same_format(&self, other: &Self) -> bool {
        let known = |header: &Self| {
            let &Self {
                is_enhanced,
                sample_rate,
                mode,
                has_low_channel,
                ..
            } = header;
            (is_enhanced, sample_rate, mode, has_low_channel)
        };
        known(self) == known(other)
    }

    /// Enough for all fields that are looked at.
    pub(crate) const BYTES: usize = 12;

    pub(crate) fn parse(data: &[u8]) -> Option<Self> {
        const VERSION: usize = 5;
        if !data.starts_with(&SYNC) {
            return None;
        }
        let version = data.get(VERSION)? >> 3;
        match version {
            0..=NEWEST_AC3 => Self::parse_plain(data),
            OLDEST_ENHANCED..=NEWEST_ENHANCED => Self::parse_enhanced(data),
            _ => None,
        }
    }

    fn parse_plain(data: &[u8]) -> Option<Self> {
        /// In kbit/s, for two codes each.
        const BIT_RATES: [usize; 19] = [
            32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 448, 512, 576, 640,
        ];
        const CHECKSUM_BITS: u32 = 16;
        let mut reader = BitReader::new(data);
        reader.bits(16 + CHECKSUM_BITS);
        let rate_code = reader.bits(2) as usize;
        let size_code = reader.bits(6) as usize;
        let bit_rate = *BIT_RATES.get(size_code / 2)?;
        let words = match rate_code {
            0 => bit_rate * 2,
            1 => bit_rate * 320 / 147 + size_code % 2,
            _ => bit_rate * 3,
        };
        reader.bits(5 + 3);
        let mode = reader.bits(3) as u8;
        let has_center = mode & 1 != 0 && mode != 1;
        let has_surround = mode & 4 != 0;
        let is_stereo = mode == 2;
        reader.bits(2 * (u32::from(has_center) + u32::from(has_surround) + u32::from(is_stereo)));
        Some(Self {
            is_enhanced: false,
            bytes: words * 2,
            sample_rate: *SAMPLE_RATES.get(rate_code)?,
            rate_code,
            blocks: MOST_BLOCKS,
            mode,
            has_low_channel: reader.bit(),
            stream: Stream::Independent,
            number: 0,
            map: None,
            fields: reader.position(),
        })
    }

    fn parse_enhanced(data: &[u8]) -> Option<Self> {
        const HALF_RATE: usize = 3;
        const BLOCKS: [usize; 4] = [1, 2, 3, MOST_BLOCKS];
        const SHORTEST: usize = 12;
        let mut reader = BitReader::new(data);
        reader.bits(16);
        let stream = match reader.bits(2) {
            0 => Stream::Independent,
            1 => Stream::Dependent,
            2 => Stream::Converted,
            _ => return None,
        };
        let number = reader.bits(3) as u8;
        let bytes = (reader.bits(11) as usize + 1) * 2;
        let (first, second) = (reader.bits(2) as usize, reader.bits(2) as usize);
        let (rate_code, blocks, shift) = if first == HALF_RATE {
            (second, MOST_BLOCKS, 1)
        } else {
            (first, *BLOCKS.get(second)?, 0)
        };
        let mode = reader.bits(3) as u8;
        let has_low_channel = reader.bit();
        reader.bits(5);
        let fields = reader.position();
        for _ in 0..if mode == 0 { 2 } else { 1 } {
            reader.bits(5);
            if reader.bit() {
                reader.bits(8);
            }
        }
        let map = (stream == Stream::Dependent && reader.bit()).then(|| reader.bits(16) as u16);
        Some(Self {
            is_enhanced: true,
            bytes,
            sample_rate: *SAMPLE_RATES.get(rate_code)? >> shift,
            rate_code,
            blocks,
            mode,
            has_low_channel,
            stream,
            number,
            map,
            fields,
        })
        .filter(|header| header.bytes >= SHORTEST)
    }

    pub(super) fn full_channels(&self) -> usize {
        coded_places(self.mode).len()
    }

    /// Bits of [`Speakers`] for each coded channel, the one for low frequencies at last; `None` when the map does not fit the channels.
    pub(super) fn places(&self) -> Option<Vec<u32>> {
        let low = self.has_low_channel.then(|| Speakers::LOW_FREQUENCY.mask());
        let usual = coded_places(self.mode).iter().copied().chain(low);
        let Some(map) = self.map else {
            return Some(usual.collect());
        };
        let marked = (0_u32..).zip(PLACES).filter(|(bit, _)| map << bit & 0x8000 != 0);
        let places: Vec<_> = marked.flat_map(|(_, places)| places).copied().collect();
        (places.len() == usual.count()).then_some(places)
    }

    /// Whether the frame begins the sound that is played. Other independent streams are other programs.
    fn is_first_stream(&self) -> bool {
        self.stream != Stream::Dependent && self.number == 0
    }

    /// Half of the usual sample rates, which only E-AC-3 has.
    pub(super) fn is_half_rate(&self) -> bool {
        !SAMPLE_RATES.contains(&self.sample_rate)
    }

    pub(crate) fn samples(&self) -> usize {
        self.blocks * BLOCK_SAMPLES
    }
}

fn coded_places(mode: u8) -> &'static [u32] {
    MODES.get(usize::from(mode)).copied().unwrap_or_default()
}

/// A frame together with those that follow it for the same time: more channels and other programs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Group {
    pub(crate) first: FrameHeader,
    /// Bits of [`Speakers`].
    speakers: u32,
    pub(crate) bytes: usize,
}

impl Group {
    /// More than streams that are known have. A longer one is cut here.
    pub(crate) const MOST_BYTES: usize = 6 * MOST_FRAME_BYTES;

    /// Frames count as far as `data` holds their headers.
    pub(crate) fn parse(data: &[u8]) -> Option<Self> {
        let first = FrameHeader::parse(data).filter(FrameHeader::is_first_stream)?;
        let mut group = Self {
            first,
            speakers: mask_of(&first),
            bytes: first.bytes,
        };
        let mut is_first_program = true;
        while let Some(next) = data.get(group.bytes..).and_then(FrameHeader::parse) {
            if next.is_first_stream() || group.bytes + next.bytes > Self::MOST_BYTES {
                break;
            }
            is_first_program &= next.stream == Stream::Dependent;
            if is_first_program {
                group.speakers |= mask_of(&next);
            }
            group.bytes += next.bytes;
        }
        Some(group)
    }

    pub(crate) const fn channels(&self) -> Channels {
        Channels::at_speakers(Speakers::from_mask(self.speakers))
    }

    pub(crate) fn is_same_stream(&self, other: &Self) -> bool {
        self.first.has_same_format(&other.first)
    }
}

fn mask_of(header: &FrameHeader) -> u32 {
    header
        .places()
        .unwrap_or_default()
        .into_iter()
        .fold(0, |all, place| all | place)
}

/// Samples of one channel in a packet of `len` bytes that begins with `start`. Containers join shorter frames until they have as many as AC-3 has.
#[cfg(any(feature = "matroska", feature = "flv"))]
pub(crate) fn samples_in_packet(start: &[u8], len: u64) -> Option<u32> {
    let first = FrameHeader::parse(start)?;
    let is_joined = len > first.bytes as u64;
    let blocks = if is_joined { MOST_BLOCKS } else { first.blocks };
    Some((blocks * BLOCK_SAMPLES) as u32)
}
