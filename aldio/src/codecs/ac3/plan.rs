//! What a frame tells once for all of its blocks.
#![expect(
    clippy::indexing_slicing,
    reason = "blocks and channels are below the lengths of the arrays"
)]

use super::{
    Fault,
    header::{FULL_CHANNELS, FrameHeader, MOST_BLOCKS, Stream},
};
use crate::bits::BitReader;

/// Place of the channel for low frequencies in lists of all channels.
pub(super) const LOW: usize = FULL_CHANNELS;
/// Place of the channel that others are joined in.
pub(super) const JOINT: usize = FULL_CHANNELS + 1;
pub(super) const ALL_CHANNELS: usize = FULL_CHANNELS + 2;

/// How many lines share an exponent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Strategy {
    /// The exponents of the last block count.
    #[default]
    Reuse,
    One,
    Two,
    Four,
}

impl Strategy {
    pub(super) const fn from_code(code: u64) -> Self {
        match code {
            0 => Self::Reuse,
            1 => Self::One,
            2 => Self::Two,
            _ => Self::Four,
        }
    }

    pub(super) const fn lines(self) -> usize {
        match self {
            Self::Reuse => 0,
            Self::One => 1,
            Self::Two => 2,
            Self::Four => 4,
        }
    }
}

/// Table E.1.9: strategies of six blocks, as digits of the codes that single blocks have.
const STRATEGIES: [u32; 32] = [
    100_000, 100_003, 100_020, 100_033, 200_200, 200_203, 200_320, 200_333, 201_000, 202_003, 202_020, 202_033,
    203_200, 203_203, 203_320, 203_333, 310_000, 310_003, 320_020, 320_033, 320_200, 320_203, 320_320, 320_333,
    331_000, 332_003, 332_020, 332_033, 333_200, 333_203, 333_320, 333_333,
];

fn strategies_of(code: u64) -> [Strategy; MOST_BLOCKS] {
    let mut digits = STRATEGIES[code as usize];
    let mut strategies = [Strategy::Reuse; MOST_BLOCKS];
    for strategy in strategies.iter_mut().rev() {
        *strategy = Strategy::from_code(u64::from(digits % 10));
        digits /= 10;
    }
    strategies
}

/// Where the offsets of the noise are told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Offsets {
    /// In front of the first block, coarse and fine.
    Frame(i32, i32),
    /// In blocks, one for all channels.
    Block,
    /// In blocks, one for each channel.
    Channels,
}

#[derive(Debug, Clone)]
pub(super) struct Plan {
    pub(super) offsets: Offsets,
    pub(super) has_switches: bool,
    pub(super) has_noise_flags: bool,
    pub(super) has_model: bool,
    pub(super) has_fast_gains: bool,
    pub(super) has_corrections: bool,
    pub(super) has_padding: bool,
    /// For E-AC-3, whether each block tells how channels are joined, and whether they are.
    pub(super) joining: [Option<bool>; MOST_BLOCKS],
    /// For E-AC-3, by block and channel.
    pub(super) strategies: [[Strategy; ALL_CHANNELS]; MOST_BLOCKS],
    /// Channels with the adaptive hybrid transform over all blocks.
    pub(super) is_hybrid: [bool; ALL_CHANNELS],
    /// Notches at the edges of copied bands.
    pub(super) notches: [Option<u8>; FULL_CHANNELS],
}

impl Plan {
    /// AC-3 tells everything in its blocks. Leaves the reader at the first of them.
    pub(super) fn plain(header: &FrameHeader, reader: &mut BitReader<'_>) -> Self {
        reader.skip_far(header.fields);
        for _ in 0..if header.mode == 0 { 2 } else { 1 } {
            const LOUDNESS_BITS: u32 = 5;
            reader.bits(LOUDNESS_BITS);
            for bits in [8, 8, 5 + 2] {
                if reader.bit() {
                    reader.bits(bits);
                }
            }
        }
        reader.bits(2);
        for _ in 0..2 {
            const TIME_CODE_BITS: u32 = 14;
            if reader.bit() {
                reader.bits(TIME_CODE_BITS);
            }
        }
        skip_more_information(reader);
        Self {
            offsets: Offsets::Channels,
            has_switches: true,
            has_noise_flags: true,
            has_model: true,
            has_fast_gains: true,
            has_corrections: true,
            has_padding: true,
            joining: [None; MOST_BLOCKS],
            strategies: Default::default(),
            is_hybrid: Default::default(),
            notches: Default::default(),
        }
    }

    pub(super) fn enhanced(header: &FrameHeader, reader: &mut BitReader<'_>) -> Result<Self, Fault> {
        skip_information(header, reader);
        let channels = header.full_channels();
        let blocks = header.blocks;
        let is_long = blocks == MOST_BLOCKS;
        let has_strategies = !is_long || reader.bit();
        let has_hybrid = is_long && reader.bit();
        let offsets = reader.bits(2);
        let has_transients = reader.bit();
        let mut plan = Self {
            offsets: match offsets {
                0 => Offsets::Frame(0, 0),
                1 => Offsets::Block,
                2 => Offsets::Channels,
                _ => return Err(Fault::Damaged("a frame has a reserved kind of noise offsets")),
            },
            has_switches: reader.bit(),
            has_noise_flags: reader.bit(),
            has_model: reader.bit(),
            has_fast_gains: reader.bit(),
            has_corrections: reader.bit(),
            has_padding: reader.bit(),
            joining: [None; MOST_BLOCKS],
            strategies: Default::default(),
            is_hybrid: Default::default(),
            notches: Default::default(),
        };
        let has_notches = reader.bit();
        let mut is_joined = [false; MOST_BLOCKS];
        if header.mode > 1 {
            for block in 0..blocks {
                if block == 0 || reader.bit() {
                    is_joined[block] = reader.bit();
                    plan.joining[block] = Some(is_joined[block]);
                } else {
                    is_joined[block] = is_joined[block - 1];
                }
            }
        }
        plan.read_strategies(header, has_strategies, is_joined, reader);
        if header.stream == Stream::Independent && (is_long || reader.bit()) {
            // For those who make AC-3 of it.
            reader.bits(5 * channels as u32);
        }
        if has_hybrid {
            plan.read_hybrid(header, is_joined == [true; MOST_BLOCKS], reader);
        }
        if let Offsets::Frame(coarse, fine) = &mut plan.offsets {
            *coarse = reader.bits(6) as i32;
            *fine = reader.bits(4) as i32;
        }
        if has_transients {
            const PLACE_AND_LENGTH_BITS: u32 = 10 + 8;
            for _ in 0..channels {
                if reader.bit() {
                    reader.bits(PLACE_AND_LENGTH_BITS);
                }
            }
        }
        if has_notches {
            for notch in &mut plan.notches[..channels] {
                *notch = reader.bit().then(|| reader.bits(5) as u8);
            }
        }
        if blocks > 1 && reader.bit() {
            let words = header.bytes / 2;
            let place_bits = 4 + words.next_power_of_two().ilog2();
            for _ in 1..blocks {
                reader.bits(place_bits);
            }
        }
        Ok(plan)
    }

    fn read_strategies(
        &mut self,
        header: &FrameHeader,
        has_single: bool,
        is_joined: [bool; MOST_BLOCKS],
        reader: &mut BitReader<'_>,
    ) {
        let channels = header.full_channels();
        if has_single {
            for (strategies, is_joined) in self.strategies.iter_mut().zip(is_joined).take(header.blocks) {
                if is_joined {
                    strategies[JOINT] = Strategy::from_code(reader.bits(2));
                }
                for strategy in &mut strategies[..channels] {
                    *strategy = Strategy::from_code(reader.bits(2));
                }
            }
        } else {
            let joint = is_joined.contains(&true).then_some(JOINT);
            for channel in joint.into_iter().chain(0..channels) {
                let found = strategies_of(reader.bits(5));
                for (strategies, found) in self.strategies.iter_mut().zip(found) {
                    strategies[channel] = found;
                }
            }
        }
        if header.has_low_channel {
            for strategies in self.strategies.iter_mut().take(header.blocks) {
                strategies[LOW] = Strategy::from_code(reader.bits(1));
            }
        }
    }

    /// Only channels whose exponents are the same in all blocks may have it.
    fn read_hybrid(&mut self, header: &FrameHeader, is_always_joined: bool, reader: &mut BitReader<'_>) {
        let is_told_once = |plan: &Self, channel: usize| {
            let blocks = plan.strategies.iter().zip(&plan.joining);
            let told = blocks.filter(|(strategies, joining)| {
                strategies[channel] != Strategy::Reuse || channel == JOINT && joining.is_some()
            });
            told.count() == 1
        };
        let joint = is_always_joined.then_some(JOINT);
        let low = header.has_low_channel.then_some(LOW);
        for channel in joint.into_iter().chain(0..header.full_channels()).chain(low) {
            self.is_hybrid[channel] = is_told_once(self, channel) && reader.bit();
        }
    }
}

fn skip_more_information(reader: &mut BitReader<'_>) {
    if reader.bit() {
        let bytes = reader.bits(6) as usize + 1;
        reader.skip_far(bytes * 8);
    }
}

/// Goes over the rest of `bsi` of E-AC-3: loudness, how programs are to be mixed, and where they come from.
pub(super) fn skip_information(header: &FrameHeader, reader: &mut BitReader<'_>) {
    let mode = header.mode;
    let is_double = mode == 0;
    let programs = if is_double { 2 } else { 1 };
    let has_surround = mode & 4 != 0;
    let is_long = header.blocks == MOST_BLOCKS;
    let skip_if_told = |reader: &mut BitReader<'_>, bits: u32| {
        if reader.bit() {
            reader.bits(bits);
        }
    };
    reader.skip_far(header.fields);
    for _ in 0..programs {
        reader.bits(5);
        skip_if_told(reader, 8);
    }
    if header.stream == Stream::Dependent {
        skip_if_told(reader, 16);
    }
    if reader.bit() {
        if mode > 2 {
            reader.bits(2);
            reader.bits(if mode & 1 != 0 { 6 } else { 0 });
        }
        reader.bits(if has_surround { 6 } else { 0 });
        if header.has_low_channel {
            skip_if_told(reader, 5);
        }
        if header.stream == Stream::Independent {
            for _ in 0..=programs {
                skip_if_told(reader, 6);
            }
            match reader.bits(2) {
                0 => {}
                1 => reader.skip_far(5),
                2 => reader.skip_far(12),
                _ => {
                    let bytes = reader.bits(5) as usize + 2;
                    reader.skip_far(bytes * 8);
                }
            }
            if mode < 2 {
                for _ in 0..programs {
                    skip_if_told(reader, 8 + 6);
                }
            }
            if reader.bit() {
                if header.blocks == 1 {
                    reader.bits(5);
                } else {
                    for _ in 0..header.blocks {
                        skip_if_told(reader, 5);
                    }
                }
            }
        }
    }
    if reader.bit() {
        reader.bits(3 + 1 + 1);
        reader.bits(if mode == 2 { 2 + 2 } else { 0 });
        reader.bits(if mode >= 6 { 2 } else { 0 });
        for _ in 0..programs {
            skip_if_told(reader, 5 + 2 + 1);
        }
        if !header.is_half_rate() {
            reader.bit();
        }
    }
    if header.stream == Stream::Independent && !is_long {
        reader.bit();
    }
    if header.stream == Stream::Converted && (is_long || reader.bit()) {
        reader.bits(6);
    }
    skip_more_information(reader);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strategies_begin_with_exponents() {
        let [first, .., last] = strategies_of(31);
        assert_eq!((first, last), (Strategy::Four, Strategy::Four));
        assert_eq!(
            strategies_of(1),
            [
                Strategy::One,
                Strategy::Reuse,
                Strategy::Reuse,
                Strategy::Reuse,
                Strategy::Reuse,
                Strategy::Four
            ]
        );
        assert!((0..32).all(|code| strategies_of(code)[0] != Strategy::Reuse));
    }
}
