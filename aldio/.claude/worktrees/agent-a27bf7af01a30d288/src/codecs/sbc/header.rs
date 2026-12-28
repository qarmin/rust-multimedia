//! The start of a frame up to its first sample, and how the bits of the samples are shared out.

use crate::{bits::BitReader, samples::Channels};

/// First byte of every frame.
pub(crate) const SYNC: u8 = 0x9c;
pub(super) const MOST_BANDS: usize = 8;
pub(super) const MOST_CHANNELS: usize = 2;
const MOST_SAMPLE_BITS: i32 = 16;
/// Below it only silence could be stored, and zeros would look like headers.
const LEAST_POOL: u8 = 2;

pub(super) type PerBand<T> = [[T; MOST_BANDS]; MOST_CHANNELS];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Mono,
    /// Two channels with the same number of bits each.
    Dual,
    Stereo,
    /// Some bands hold the mean and half the difference of both channels.
    Joint,
}

/// Everything but the scale factors.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FrameHeader {
    pub(crate) sample_rate: u32,
    pub(super) blocks: usize,
    pub(super) bands: usize,
    mode: Mode,
    by_loudness: bool,
    /// Bits of all samples of a block, in the modes with separate channels of one of them.
    pool: u8,
}

impl FrameHeader {
    /// In front of the scale factors.
    pub(crate) const BYTES: usize = 4;
    /// Header, joint bands and scale factors.
    pub(crate) const MOST_BYTES: usize = Self::BYTES + 1 + MOST_BANDS;
    /// With the largest pool.
    pub(crate) const MOST_FRAME_BYTES: usize = Self::MOST_BYTES + 16 * MOST_CHANNELS * u8::MAX as usize / 8;

    /// `None` when the fields make no sense or the checksum is wrong, which also covers the scale factors.
    pub(crate) fn parse(data: &[u8]) -> Option<Self> {
        let &[SYNC, format, pool, checksum] = data.first_chunk()? else {
            return None;
        };
        let header = Self {
            sample_rate: match format >> 6 {
                0 => 16_000,
                1 => 32_000,
                2 => 44_100,
                _ => 48_000,
            },
            blocks: 4 * (1 + usize::from(format >> 4 & 3)),
            mode: match format >> 2 & 3 {
                0 => Mode::Mono,
                1 => Mode::Dual,
                2 => Mode::Stereo,
                _ => Mode::Joint,
            },
            by_loudness: format & 2 == 0,
            bands: if format & 1 == 0 { 4 } else { MOST_BANDS },
            pool,
        };
        let is_possible = pool >= LEAST_POOL && usize::from(pool) <= header.most_pool();
        let is_right = || Some(header.checksum(data)? == checksum);
        (is_possible && is_right()?).then_some(header)
    }

    const fn is_shared(&self) -> bool {
        matches!(self.mode, Mode::Stereo | Mode::Joint)
    }

    const fn most_pool(&self) -> usize {
        MOST_SAMPLE_BITS as usize * self.bands * if self.is_shared() { 2 } else { 1 }
    }

    pub(crate) const fn channel_count(&self) -> usize {
        if matches!(self.mode, Mode::Mono) { 1 } else { 2 }
    }

    pub(crate) fn channels(&self) -> Channels {
        Channels::new(self.channel_count() as u16)
    }

    /// Samples of one channel.
    pub(crate) const fn samples(&self) -> usize {
        self.blocks * self.bands
    }

    /// Bits behind the header that tell the joint bands and the scale factors.
    const fn side_bits(&self) -> usize {
        let joint = if matches!(self.mode, Mode::Joint) {
            self.bands
        } else {
            0
        };
        joint + 4 * self.bands * self.channel_count()
    }

    /// Length of the whole frame.
    pub(crate) const fn frame_bytes(&self) -> usize {
        let pools = if self.is_shared() { 1 } else { self.channel_count() };
        Self::BYTES + (self.side_bits() + self.blocks * pools * self.pool as usize).div_ceil(8)
    }

    /// Whether frames can follow each other without any change of the decoder.
    pub(crate) fn is_same_stream(&self, other: &Self) -> bool {
        (self.sample_rate, self.blocks, self.bands, self.channel_count())
            == (other.sample_rate, other.blocks, other.bands, other.channel_count())
    }

    /// CRC of 8 bits with the polynomial x^8 + x^4 + x^3 + x^2 + 1 over all bits up to the first sample but the first byte and the checksum itself.
    fn checksum(&self, data: &[u8]) -> Option<u8> {
        const START: u8 = 0x0f;
        const POLYNOMIAL: u8 = 0x1d;
        let add = |crc: u8, bit: u8| (crc << 1) ^ if crc >> 7 == bit { 0 } else { POLYNOMIAL };
        let bits_of = |bytes: &'_ [u8]| -> Vec<u8> {
            let bits = bytes
                .iter()
                .flat_map(|&byte| (0..8).rev().map(move |shift| byte >> shift & 1));
            bits.collect()
        };
        let side = data.get(Self::BYTES..Self::BYTES + self.side_bits().div_ceil(8))?;
        let crc = bits_of(data.get(1..3)?).into_iter().fold(START, add);
        Some(bits_of(side).into_iter().take(self.side_bits()).fold(crc, add))
    }
}

/// What a frame tells in front of its samples.
pub(super) struct Side {
    /// Bands that hold the mean and half the difference of both channels.
    pub(super) is_joint: [bool; MOST_BANDS],
    pub(super) factors: PerBand<u8>,
    /// Bits of every sample.
    pub(super) bits: PerBand<u8>,
}

impl Side {
    /// `reader` is behind the header.
    pub(super) fn read(header: &FrameHeader, reader: &mut BitReader<'_>) -> Self {
        let (bands, channels) = (header.bands, header.channel_count());
        let mut is_joint = [false; MOST_BANDS];
        if header.mode == Mode::Joint {
            is_joint.iter_mut().take(bands).for_each(|joint| *joint = reader.bit());
            // The place of the last band is reserved.
            if let Some(last) = is_joint.get_mut(bands - 1) {
                *last = false;
            }
        }
        let mut factors = PerBand::default();
        for factor in factors
            .iter_mut()
            .take(channels)
            .flat_map(|channel| channel.iter_mut().take(bands))
        {
            *factor = reader.bits(4) as u8;
        }
        Self {
            is_joint,
            factors,
            bits: share_out(header, &factors),
        }
    }
}

/// How much louder than others a band has to be to get as many bits, by the sample rate.
fn offsets(header: &FrameHeader) -> [i32; MOST_BANDS] {
    match (header.bands, header.sample_rate) {
        (4, 16_000) => [-1, 0, 0, 0, 0, 0, 0, 0],
        (4, _) => [-2, 0, 0, 1, 0, 0, 0, 0],
        (_, 16_000) => [-2, 0, 0, 0, 0, 0, 0, 1],
        (_, 32_000) => [-3, 0, 0, 0, 0, 0, 1, 2],
        _ => [-4, 0, 0, 0, 0, 0, 1, 2],
    }
}

/// Bits of the samples in every band. The channels share one pool or have one each.
fn share_out(header: &FrameHeader, factors: &PerBand<u8>) -> PerBand<u8> {
    let offsets = offsets(header);
    let need = |factor: u8, offset: i32| match i32::from(factor) {
        factor if !header.by_loudness => factor,
        0 => -5,
        factor if factor > offset => (factor - offset) / 2,
        factor => factor - offset,
    };
    let (bands, channels) = (header.bands, header.channel_count());
    let mut bits = PerBand::default();
    let step = if header.is_shared() { channels } else { 1 };
    for (factors, bits) in factors.chunks(step).zip(bits.chunks_mut(step)).take(channels / step) {
        // Band after band, the channels of each next to each other.
        let needs: Vec<i32> = (0..bands)
            .flat_map(|band| factors.iter().map(move |channel| (channel, band)))
            .map(|(channel, band)| {
                need(
                    channel.get(band).copied().unwrap_or(0),
                    offsets.get(band).copied().unwrap_or(0),
                )
            })
            .collect();
        let shared = fill(&needs, i32::from(header.pool));
        for (index, value) in shared.into_iter().enumerate() {
            if let Some(bits) = bits
                .get_mut(index % step)
                .and_then(|channel| channel.get_mut(index / step))
            {
                *bits = value as u8;
            }
        }
    }
    bits
}

/// Gives bits to the bands that need most, until the pool is used up.
fn fill(needs: &[i32], pool: i32) -> Vec<i32> {
    // Going down by one, a band gets its first two bits at once and one more each time.
    let used_at = |level: i32| -> i32 {
        let of_band = |&need: &i32| match need - level {
            1 => 2,
            2..MOST_SAMPLE_BITS => 1,
            _ => 0,
        };
        needs.iter().map(of_band).sum()
    };
    let mut level = needs.iter().copied().max().unwrap_or(0).max(0);
    let (mut used, mut next) = (0, used_at(level));
    // Ends, because no pool is larger than what all bands can take.
    while used + next < pool {
        used += next;
        level -= 1;
        next = used_at(level);
    }
    if used + next == pool {
        used += next;
        level -= 1;
    }
    let of_band = |need: &i32| match need - level {
        ..2 => 0,
        bits => bits.min(MOST_SAMPLE_BITS),
    };
    let mut bits: Vec<i32> = needs.iter().map(of_band).collect();
    for (bits, need) in bits.iter_mut().zip(needs) {
        if used >= pool {
            break;
        }
        if (2..MOST_SAMPLE_BITS).contains(bits) {
            *bits += 1;
            used += 1;
        } else if need - level == 1 && used + 1 < pool {
            *bits = 2;
            used += 2;
        }
    }
    let left = usize::try_from(pool - used).unwrap_or(0);
    for bits in bits.iter_mut().filter(|bits| **bits < MOST_SAMPLE_BITS).take(left) {
        *bits += 1;
    }
    bits
}

/// A frame with the header of `data`, but without the joint bands, whose samples are all zero.
#[cfg(feature = "repair")]
pub(crate) fn silent_frame(data: &[u8]) -> Option<Vec<u8>> {
    let header = FrameHeader::parse(data)?;
    let mut writer = crate::bits::BitWriter::default();
    data.get(..FrameHeader::BYTES)?
        .iter()
        .for_each(|&byte| writer.push(byte.into(), 8));
    (0..header.side_bits()).for_each(|_| writer.push(0, 1));
    let bits = share_out(&header, &PerBand::default());
    for _ in 0..header.blocks {
        for bits in bits
            .iter()
            .take(header.channel_count())
            .flatten()
            .filter(|bits| **bits > 0)
        {
            let middle = (1 << (bits - 1)) - 1;
            writer.push(middle, (*bits).into());
        }
    }
    let mut frame = writer.bytes;
    frame.resize(header.frame_bytes(), 0);
    let checksum = header.checksum(&frame)?;
    *frame.get_mut(FrameHeader::BYTES - 1)? = checksum;
    Some(frame)
}
