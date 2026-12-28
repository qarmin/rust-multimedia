//! How the size of the step moves through a block, without its sound. Encoders go on from the block before, although every block tells its own size, so it shows where blocks are missing.

use alloc::vec::Vec;

use super::{ima, microsoft};
use crate::media::AdpcmKind;

/// Sizes of the step of every channel.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Steps {
    /// As the header of the block tells them.
    pub(crate) first: Vec<i32>,
    /// Behind its last nibble.
    pub(crate) last: Vec<i32>,
}

impl Steps {
    /// `None` for blocks that are too short and for other kinds than that of Microsoft and IMA of 4 bits in WAV.
    pub(crate) fn of_block(kind: AdpcmKind, channels: usize, block: &[u8]) -> Option<Self> {
        match kind {
            AdpcmKind::Ima => Self::of_ima(channels, block),
            AdpcmKind::Microsoft => Self::of_microsoft(channels, block),
            _ => None,
        }
    }

    fn of_ima(channels: usize, block: &[u8]) -> Option<Self> {
        let (headers, groups) = block.as_chunks::<4>().0.split_at_checked(channels)?;
        let first: Vec<_> = headers.iter().map(|&[_, _, index, _]| i32::from(index)).collect();
        let last = first.iter().enumerate().map(|(channel, &index)| {
            let groups = groups.iter().skip(channel).step_by(channels);
            let nibbles = groups.flatten().flat_map(|byte| [byte & 15, byte >> 4]);
            nibbles.fold(index, ima::next_index)
        });
        Some(Self {
            last: last.collect(),
            first,
        })
    }

    fn of_microsoft(channels: usize, block: &[u8]) -> Option<Self> {
        /// The number of the coefficients, the factor and two samples.
        const HEADER_BYTES: usize = 7;
        let (_, factors) = block.split_at_checked(channels)?;
        let nibbles = block.get(HEADER_BYTES * channels..)?;
        let factors = factors.as_chunks::<2>().0.iter().take(channels);
        let first: Vec<_> = factors.map(|&factor| i32::from(i16::from_le_bytes(factor))).collect();
        let last = first.iter().enumerate().map(|(channel, &factor)| {
            let nibbles = nibbles.iter().flat_map(|byte| [byte >> 4, byte & 15]);
            nibbles
                .skip(channel)
                .step_by(channels)
                .fold(factor, microsoft::next_factor)
        });
        Some(Self {
            last: last.collect(),
            first,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_follow_from_the_nibbles() {
        let ima = [0, 0, 10, 0, 0, 0, 88, 0, 0x07, 0, 0, 0, 0x77, 0, 0, 0];
        let steps = Steps::of_block(AdpcmKind::Ima, 2, &ima).unwrap();
        // 8 up and 7 down, and at the highest one twice up and 6 down.
        assert_eq!(steps.first, [10, 88]);
        assert_eq!(steps.last, [11, 82]);
        let microsoft = [0, 0, 1, 16, 0, 0, 0, 0x80, 0x00];
        let steps = Steps::of_block(AdpcmKind::Microsoft, 1, &microsoft).unwrap();
        assert_eq!(steps.first, [256]);
        // Three times as much, then 230 of 256 three times.
        assert_eq!(steps.last, [556]);
        assert_eq!(Steps::of_block(AdpcmKind::Microsoft, 2, &microsoft), None);
        assert_eq!(Steps::of_block(AdpcmKind::Yamaha, 1, &microsoft), None);
    }
}
