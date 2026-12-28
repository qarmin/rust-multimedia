//! What tells how a stream of TrueHD or MLP is built: the major sync, the start of every unit and where its substreams lie.

use alloc::vec::Vec;

use crate::samples::{AudioSpec, Channels, SampleFormat, Speakers};

/// Of the major sync, which begins behind the length and the time of a unit. The byte behind it tells the form.
const SYNC: [u8; 3] = [0xf8, 0x72, 0x6f];
const TRUE_HD: u8 = 0xba;
const MLP: u8 = 0xbb;
pub(crate) const UNIT_HEADER_BYTES: usize = 4;
/// Without the additional description that some streams of TrueHD have.
pub(crate) const MAJOR_SYNC_BYTES: usize = 28;
/// The longest additional description.
const MOST_MORE_BYTES: usize = 32;
/// Units between two that begin anew.
pub(crate) const MOST_UNITS: usize = 128;
pub(super) const MOST_SUBSTREAMS: usize = 4;
/// Samples of a unit at the highest rate.
pub(super) const MOST_UNIT_SAMPLES: usize = 160;

/// Loudspeakers in the order in which their bits are told, for up to six channels and for more. Those without a place in the mask of WAV are 0.
const PAIRS: [&[u32]; 13] = {
    const TOP_FRONT_LEFT: u32 = 1 << 12;
    const TOP_FRONT_CENTER: u32 = 1 << 13;
    const TOP_FRONT_RIGHT: u32 = 1 << 14;
    const TOP_CENTER: u32 = 1 << 11;
    [
        &LEFT_RIGHT,
        &[CENTER],
        &[LOW],
        &SURROUND,
        &[TOP_FRONT_LEFT, TOP_FRONT_RIGHT],
        &[
            Speakers::FRONT_LEFT_OF_CENTER.mask(),
            Speakers::FRONT_RIGHT_OF_CENTER.mask(),
        ],
        &[Speakers::BACK_LEFT.mask(), Speakers::BACK_RIGHT.mask()],
        &[BACK],
        &[TOP_CENTER],
        &[0, 0],
        &[0, 0],
        &[TOP_FRONT_CENTER],
        &[0],
    ]
};
const LEFT_RIGHT: [u32; 2] = [Speakers::FRONT_LEFT.mask(), Speakers::FRONT_RIGHT.mask()];
const CENTER: u32 = Speakers::FRONT_CENTER.mask();
const LOW: u32 = Speakers::LOW_FREQUENCY.mask();
const BACK: u32 = Speakers::BACK_CENTER.mask();
const SURROUND: [u32; 2] = [Speakers::SIDE_LEFT.mask(), Speakers::SIDE_RIGHT.mask()];

/// The groups of channels of DVD-Audio, by their number.
const ARRANGEMENTS: [&[u32]; 21] = {
    const L: u32 = LEFT_RIGHT[0];
    const R: u32 = LEFT_RIGHT[1];
    const C: u32 = CENTER;
    const S: u32 = BACK;
    const LS: u32 = SURROUND[0];
    const RS: u32 = SURROUND[1];
    [
        &[C],
        &[L, R],
        &[L, R, S],
        &[L, R, LS, RS],
        &[L, R, LOW],
        &[L, R, LOW, S],
        &[L, R, LOW, LS, RS],
        &[L, R, C],
        &[L, R, C, S],
        &[L, R, C, LS, RS],
        &[L, R, C, LOW],
        &[L, R, C, LOW, S],
        &[L, R, C, LOW, LS, RS],
        &[L, R, C, S],
        &[L, R, C, LS, RS],
        &[L, R, C, LOW],
        &[L, R, C, LOW, S],
        &[L, R, C, LOW, LS, RS],
        &[L, R, LS, RS, LOW],
        &[L, R, LS, RS, C],
        &[L, R, LS, RS, C, LOW],
    ]
};

/// How the sound is built from here on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MajorSync {
    pub(crate) is_mlp: bool,
    pub(crate) sample_rate: u32,
    pub(crate) bits: u8,
    pub(super) substreams: usize,
    /// Bits of the substreams that make the sound with the most channels. Substreams for objects are not among them.
    pub(super) used: u8,
    /// A bit for each entry of [`PAIRS`], or the number of one of [`ARRANGEMENTS`].
    assignment: u16,
    /// The fifth entry of [`PAIRS`] means two loudspeakers above the sides, and no later one is told.
    has_sides_above: bool,
    pub(super) bytes: usize,
}

impl MajorSync {
    /// Reads the start of a unit; `None` when it has no major sync or one that is not right.
    pub(crate) fn parse(unit: &[u8]) -> Option<Self> {
        const SIGNATURE: [u8; 2] = [0xb7, 0x52];
        const CHECKSUM_BYTES: usize = 2;
        let data = unit.get(UNIT_HEADER_BYTES..)?;
        let fields: &[u8; MAJOR_SYNC_BYTES] = data.first_chunk()?;
        let is_mlp = match *fields {
            [a, b, c, TRUE_HD, ..] if [a, b, c] == SYNC => false,
            [a, b, c, MLP, ..] if [a, b, c] == SYNC => true,
            _ => return None,
        };
        if fields[8..10] != SIGNATURE {
            return None;
        }
        let more = if !is_mlp && fields[25] & 1 != 0 {
            2 + usize::from(fields[26] >> 4) * 2
        } else {
            0
        };
        let bytes = MAJOR_SYNC_BYTES + more;
        let (sync, checksum) = data.get(..bytes)?.split_at(bytes - CHECKSUM_BYTES);
        if checksum != checksum_of_sync(sync).to_be_bytes() {
            return None;
        }
        let format = u32::from_be_bytes([fields[4], fields[5], fields[6], fields[7]]);
        let substreams = usize::from(fields[16] >> 4);
        let info = fields[17];
        let (rate_code, bits, used, assignment) = if is_mlp {
            let bits = *[16, 20, 24].get((format >> 28) as usize)?;
            let used = if info & 8 != 0 { 0b11 } else { 0b1 };
            (format >> 20 & 0xf, bits, used, format & 0x1f)
        } else {
            // Those for eight channels, for six and for two, of which some may be the same.
            let used = [info >> 4 & 7, info >> 2 & 3, 1];
            let used = used.into_iter().find(|&used| used != 0)?;
            (format >> 28, 24, used, format & 0x1fff)
        };
        let sample_rate = match rate_code {
            0..=2 => 48_000 << rate_code,
            8..=10 => 44_100 << (rate_code - 8),
            _ => return None,
        };
        let sync = Self {
            is_mlp,
            sample_rate,
            bits,
            substreams,
            used,
            assignment: assignment as u16,
            has_sides_above: !is_mlp && fields[10] & 8 != 0,
            bytes,
        };
        let is_right =
            (1..=MOST_SUBSTREAMS).contains(&substreams) && sync.top() < substreams && !sync.places().is_empty();
        is_right.then_some(sync)
    }

    /// Of one channel in a unit.
    pub(crate) const fn unit_samples(&self) -> usize {
        unit_samples(self.sample_rate)
    }

    /// The last of the used substreams, whose matrices make the sound.
    pub(super) const fn top(&self) -> usize {
        (u8::BITS - 1 - self.used.leading_zeros()) as usize
    }

    /// Loudspeakers in the order of the codec, 0 for those that have no place in the mask of WAV.
    pub(super) fn places(&self) -> Vec<u32> {
        if self.is_mlp {
            let places = ARRANGEMENTS.get(usize::from(self.assignment));
            return places.copied().unwrap_or_default().to_vec();
        }
        const SIDES_ABOVE: usize = 4;
        let told = PAIRS.iter().copied().enumerate();
        let told = told.filter(|(bit, _)| self.assignment >> bit & 1 != 0);
        if self.has_sides_above {
            let told = told.take_while(|&(bit, _)| bit <= SIDES_ABOVE);
            let told = told.map(|(bit, places)| if bit == SIDES_ABOVE { &[0, 0] } else { places });
            return told.flatten().copied().collect();
        }
        told.flat_map(|(_, places)| places).copied().collect()
    }

    pub(crate) fn channels(&self) -> Channels {
        let places = self.places();
        let mask = places.iter().fold(0, |all, place| all | place);
        Channels::with_mask(places.len() as u16, mask)
    }

    pub(super) fn spec(&self) -> AudioSpec {
        AudioSpec {
            sample_rate: self.sample_rate,
            channels: self.channels(),
            format: SampleFormat::Int { bits: self.bits },
        }
    }

    pub(crate) fn is_same_stream(&self, other: &Self) -> bool {
        self == other
    }
}

/// Of one channel in a unit.
pub(crate) const fn unit_samples(sample_rate: u32) -> usize {
    const AT_USUAL_RATE: usize = 40;
    const LOWEST_RATE: u32 = 44_100;
    let factor = (sample_rate / LOWEST_RATE) as usize;
    AT_USUAL_RATE * if factor == 0 { 1 } else { factor }
}

/// Where the substreams of a unit lie.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Directory {
    ends: [usize; MOST_SUBSTREAMS],
    has_checksum: [bool; MOST_SUBSTREAMS],
    start: usize,
    substreams: usize,
}

const CHECKSUMS_BYTES: usize = 2;

impl Directory {
    /// `None` when the check of the header fails or a substream reaches behind the unit, which has `bytes`.
    fn parse(unit: &[u8], bytes: usize, sync: Option<&MajorSync>, substreams: usize) -> Option<Self> {
        let mut place = UNIT_HEADER_BYTES + sync.map_or(0, |sync| sync.bytes);
        let mut parity = xor(unit.get(..UNIT_HEADER_BYTES)?);
        let mut directory = Self {
            substreams,
            ..Self::default()
        };
        for (end, has_checksum) in directory
            .ends
            .iter_mut()
            .zip(&mut directory.has_checksum)
            .take(substreams)
        {
            let entry: [u8; 2] = *unit.get(place..)?.first_chunk()?;
            let entry_bytes = if entry[0] & 0x80 != 0 { 4 } else { 2 };
            parity ^= xor(unit.get(place..place + entry_bytes)?);
            place += entry_bytes;
            *has_checksum = entry[0] & 0x20 != 0;
            *end = usize::from(u16::from_be_bytes(entry) & 0xfff) * 2;
        }
        directory.start = place;
        let mut last = 0;
        for end in directory.ends.iter().take(substreams) {
            if *end < last {
                return None;
            }
            last = *end;
        }
        ((parity >> 4) ^ (parity & 0xf) == 0xf && place + last <= bytes).then_some(directory)
    }

    /// The bytes of a substream without its checksums, and these when it has them.
    pub(super) fn substream<'a>(&self, unit: &'a [u8], index: usize) -> Option<(&'a [u8], Option<[u8; 2]>)> {
        let start = index
            .checked_sub(1)
            .map_or(Some(0), |last| self.ends.get(last).copied())?;
        let data = unit.get(self.start + start..self.start + *self.ends.get(index)?)?;
        if !*self.has_checksum.get(index)? {
            return Some((data, None));
        }
        let (data, checksums) = data.split_at_checked(data.len().checked_sub(CHECKSUMS_BYTES)?)?;
        Some((data, checksums.first_chunk().copied()))
    }

    /// Where a substream begins in its unit.
    pub(super) fn offset_of(&self, index: usize) -> usize {
        let last = index.checked_sub(1).and_then(|last| self.ends.get(last));
        self.start + last.copied().unwrap_or(0)
    }

    /// Samples at the end of the last unit that only fill it up.
    fn padding(&self, unit: &[u8]) -> usize {
        (0..self.substreams)
            .map(|index| {
                let (data, _) = self.substream(unit, index)?;
                padding_told_by(*data.last_chunk()?)
            })
            .min()
            .flatten()
            .unwrap_or(0)
    }
}

/// The word at the end of a stream.
fn padding_told_by(word: [u8; 4]) -> Option<usize> {
    const END: u32 = 0xd234_e000;
    let word = u32::from_be_bytes(word);
    (word & 0xffff_e000 == END).then_some((word & 0x1fff) as usize)
}

/// A unit at the start of `data`.
#[derive(Debug, Clone, Copy)]
pub(super) struct Unit<'a> {
    pub(super) data: &'a [u8],
    pub(super) sync: Option<MajorSync>,
    pub(super) directory: Directory,
    /// Samples of one channel.
    pub(super) samples: usize,
}

impl<'a> Unit<'a> {
    /// `last` is the major sync in front of it. `None` when something is wrong with the header, or the unit is cut off.
    pub(super) fn parse(data: &'a [u8], last: Option<&MajorSync>) -> Option<Self> {
        let data = data.get(..unit_bytes(data)?)?;
        let sync = MajorSync::parse(data);
        if sync.is_none() && has_sync(data) {
            return None;
        }
        let valid = sync.as_ref().or(last)?;
        let directory = Directory::parse(data, data.len(), sync.as_ref(), valid.substreams)?;
        let samples = valid.unit_samples();
        let padding = directory.padding(data);
        Some(Self {
            data,
            sync,
            directory,
            samples: if padding < samples { samples - padding } else { samples },
        })
    }
}

/// Whether some more units stand behind the first one, which has to have a major sync, or the end of the data.
pub(crate) fn is_followed(data: &[u8]) -> bool {
    const SURE_UNITS: usize = 4;
    let Some(sync) = MajorSync::parse(data) else {
        return false;
    };
    let mut rest = data;
    for _ in 0..SURE_UNITS {
        let Some(bytes) = unit_bytes(rest) else {
            return rest.len() < UNIT_HEADER_BYTES;
        };
        // The directory is only cut off at the end.
        let next = MajorSync::parse(rest);
        let is_unit = Directory::parse(rest, bytes, next.as_ref(), sync.substreams).is_some();
        if !is_unit && rest.len() > Group::HEADER_BYTES {
            return false;
        }
        rest = rest.get(bytes..).unwrap_or_default();
    }
    true
}

/// Where the last unit begins when it is not whole. `data` is the end of a stream.
#[cfg(feature = "mpegps")]
pub(crate) fn start_of_cut_unit(data: &[u8]) -> Option<usize> {
    let mut starts = memchr::memmem::rfind_iter(data, &SYNC);
    let mut place = starts.find_map(|sync| {
        let start = sync.checked_sub(UNIT_HEADER_BYTES)?;
        MajorSync::parse(data.get(start..)?).map(|_| start)
    })?;
    while let Some(rest) = data.get(place..).filter(|rest| !rest.is_empty()) {
        match unit_bytes(rest) {
            Some(bytes) if bytes <= rest.len() => place += bytes,
            None if rest.len() >= UNIT_HEADER_BYTES => return None,
            _ => return Some(place),
        }
    }
    None
}

/// Length that the header of a unit tells.
pub(super) fn unit_bytes(data: &[u8]) -> Option<usize> {
    let header: &[u8; 2] = data.first_chunk()?;
    let bytes = usize::from(u16::from_be_bytes(*header) & 0xfff) * 2;
    (bytes > UNIT_HEADER_BYTES).then_some(bytes)
}

pub(crate) fn has_sync(data: &[u8]) -> bool {
    data.get(UNIT_HEADER_BYTES..)
        .is_some_and(|data| data.starts_with(&SYNC))
}

/// All units from a major sync up to the next one, which can be decoded alone.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Group {
    pub(crate) sync: MajorSync,
    pub(crate) bytes: usize,
    /// Of one channel.
    pub(crate) samples: u32,
    /// The lowest bits of the number of the first sample.
    time: u16,
}

impl Group {
    /// First byte of the major sync, behind the header of the unit.
    pub(crate) const SYNC_BYTE: u8 = SYNC[0];
    /// Up to the time in the first substream.
    pub(crate) const HEADER_BYTES: usize =
        UNIT_HEADER_BYTES + MAJOR_SYNC_BYTES + MOST_MORE_BYTES + MOST_SUBSTREAMS * 4 + 4;
    /// Longer than any at the highest rate that the format allows.
    pub(crate) const MOST_BYTES: usize = 1 << 19;

    /// Goes as far as `data` holds the units. Of the last one the header is enough, which then tells more bytes than there are.
    pub(crate) fn parse(data: &[u8]) -> Option<Self> {
        let sync = MajorSync::parse(data)?;
        let time = output_time(data, &sync)?;
        let unit_samples = sync.unit_samples() as u32;
        let (mut bytes, mut samples) = (0, 0);
        for index in 0..MOST_UNITS {
            let Some(rest) = data.get(bytes..).filter(|rest| !rest.is_empty()) else {
                break;
            };
            if index > 0 && has_sync(rest) {
                break;
            }
            if rest.len() < UNIT_HEADER_BYTES {
                // Tells that more has to be read.
                bytes += UNIT_HEADER_BYTES;
                break;
            }
            let Some(len) = unit_bytes(rest) else {
                return Self::up_to_next(data, sync, time);
            };
            let Some(unit) = Unit::parse(rest, Some(&sync)) else {
                if len > rest.len() {
                    (bytes, samples) = (bytes + len, samples + unit_samples);
                    break;
                }
                return Self::up_to_next(data, sync, time);
            };
            bytes += len;
            samples += unit.samples as u32;
        }
        (bytes <= Self::MOST_BYTES).then_some(Self {
            sync,
            bytes,
            samples,
            time,
        })
    }

    /// With damage between the units: the next major sync tells the time and so how many there were.
    fn up_to_next(data: &[u8], sync: MajorSync, time: u16) -> Option<Self> {
        let most = data.len().min(Self::MOST_BYTES);
        let mut from = UNIT_HEADER_BYTES + sync.bytes;
        loop {
            let place = memchr::memmem::find(data.get(from..most)?, &SYNC)? + from;
            let bytes = place - UNIT_HEADER_BYTES;
            from = place + 1;
            let Some((next, next_time)) = data.get(bytes..).and_then(|next| {
                let sync = MajorSync::parse(next)?;
                Some((sync, output_time(next, &sync)?))
            }) else {
                continue;
            };
            let samples = u32::from(next_time.wrapping_sub(time));
            let unit_samples = sync.unit_samples() as u32;
            let is_right =
                next == sync && samples.is_multiple_of(unit_samples) && samples / unit_samples <= MOST_UNITS as u32;
            return (is_right && samples > 0).then_some(Self {
                sync,
                bytes,
                samples,
                time,
            });
        }
    }

    /// Samples between the end of this group and the start of another one, when they are fewer than what the numbers can count.
    pub(crate) fn samples_up_to(&self, next: &Self) -> u32 {
        next.time
            .wrapping_sub(self.time)
            .wrapping_sub(self.samples as u16)
            .into()
    }
}

/// Of the first substream, which begins anew behind a major sync.
fn output_time(unit: &[u8], sync: &MajorSync) -> Option<u16> {
    /// The flags of a block with a header that begins anew, and the mark of the first substream.
    const RESTART: [u8; 2] = [0xf1, 0xea];
    let mut place = UNIT_HEADER_BYTES + sync.bytes;
    for _ in 0..sync.substreams {
        place += if unit.get(place)? & 0x80 != 0 { 4 } else { 2 };
    }
    let time = unit.get(place..)?.strip_prefix(&RESTART)?.first_chunk()?;
    Some(u16::from_be_bytes(*time))
}

/// The two checksums behind a substream.
pub(super) fn checksums_of(data: &[u8]) -> [u8; 2] {
    const PARITY: u8 = 0xa9;
    const START: u8 = 0xa2;
    const POLYNOMIAL: u8 = 0x63;
    let crc = data.iter().fold(START, |crc, &byte| {
        let shifted = (0..8).fold(crc, |crc: u8, _| {
            crc << 1 ^ if crc & 0x80 == 0 { 0 } else { POLYNOMIAL }
        });
        shifted ^ byte
    });
    [xor(data) ^ PARITY, crc]
}

pub(super) fn xor(data: &[u8]) -> u8 {
    data.iter().fold(0, |all, &byte| all ^ byte)
}

/// The remainder of the data divided by x^16 + x^5 + x^3 + x^2 + 1.
fn checksum_of_sync(data: &[u8]) -> u16 {
    const POLYNOMIAL: u16 = 0x2d;
    data.iter().fold(0, |crc, &byte| {
        let shifted = (0..8).fold(crc, |crc: u16, _| {
            crc << 1 ^ if crc & 0x8000 == 0 { 0 } else { POLYNOMIAL }
        });
        shifted ^ u16::from(byte)
    })
}
