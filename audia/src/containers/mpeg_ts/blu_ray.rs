//! PCM of Blu-ray and cameras: frames of 5 ms, whose channels stand in an order of their own.

use alloc::{boxed::Box, vec::Vec};

use super::pcm_frames::{self, FrameFormat};
use crate::{
    containers::Demuxer,
    error::Result,
    input::Input,
    samples::{Channels, Speakers},
};

/// What the last two bytes of a header tell, the same in all frames of a stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BluRay {
    channels: Channels,
    /// For each channel in the order of the bits of [`Speakers`], its place in the frame.
    order: &'static [usize],
    sample_rate: u32,
    bits: u8,
}

impl BluRay {
    const fn sample_bytes(self) -> usize {
        self.bits.div_ceil(8) as usize
    }
}

impl FrameFormat for BluRay {
    const IS_LIKE_SILENCE: bool = false;

    fn parse([channels, bits]: [u8; 2]) -> Option<Self> {
        const FRONT: Speakers = Speakers::FRONT_LEFT.with(Speakers::FRONT_RIGHT);
        const FRONT_3: Speakers = FRONT.with(Speakers::FRONT_CENTER);
        const SIDES: Speakers = Speakers::SIDE_LEFT.with(Speakers::SIDE_RIGHT);
        const BACK: Speakers = Speakers::BACK_LEFT.with(Speakers::BACK_RIGHT);
        const FRONT_AND_SIDES: Speakers = FRONT_3.with(SIDES);
        const LOW: Speakers = Speakers::LOW_FREQUENCY;
        let (speakers, order): (_, &[usize]) = match channels >> 4 {
            1 => (Speakers::FRONT_CENTER, &[0]),
            3 => (FRONT, &[0, 1]),
            4 => (FRONT_3, &[0, 1, 2]),
            5 => (FRONT.with(Speakers::BACK_CENTER), &[0, 1, 2]),
            6 => (FRONT_3.with(Speakers::BACK_CENTER), &[0, 1, 2, 3]),
            7 => (FRONT.with(SIDES), &[0, 1, 2, 3]),
            8 => (FRONT_AND_SIDES, &[0, 1, 2, 3, 4]),
            9 => (FRONT_AND_SIDES.with(LOW), &[0, 1, 2, 5, 3, 4]),
            10 => (FRONT_AND_SIDES.with(BACK), &[0, 1, 2, 4, 5, 3, 6]),
            11 => (FRONT_AND_SIDES.with(BACK).with(LOW), &[0, 1, 2, 7, 4, 5, 3, 6]),
            _ => return None,
        };
        let sample_rate = match channels & 0x0f {
            1 => 48_000,
            4 => 96_000,
            5 => 192_000,
            _ => return None,
        };
        let bits = match bits >> 6 {
            1 => 16,
            2 => 20,
            3 => 24,
            _ => return None,
        };
        Some(Self {
            channels: Channels::at_speakers(speakers),
            order,
            sample_rate,
            bits,
        })
    }

    fn channels(self) -> Channels {
        self.channels
    }

    fn sample_rate(self) -> u32 {
        self.sample_rate
    }

    fn bits(self) -> u8 {
        self.bits
    }

    /// An odd number of channels gets a silent one.
    fn group_bytes(self) -> usize {
        self.order.len().next_multiple_of(2) * self.sample_bytes()
    }

    /// The channels in their usual order.
    fn unpack(self, frame: &[u8]) -> Vec<u8> {
        let bytes = self.sample_bytes();
        let mut out = Vec::with_capacity(frame.len());
        for group in frame.chunks_exact(self.group_bytes()) {
            for place in self.order {
                out.extend_from_slice(
                    group
                        .get(place * bytes..)
                        .and_then(|rest| rest.get(..bytes))
                        .unwrap_or_default(),
                );
            }
        }
        out
    }

    #[cfg(all(feature = "repair", feature = "pcm"))]
    fn pack(self, packet: &[u8], _position: u64, frame: &mut Vec<u8>) {
        let sample_bytes = self.sample_bytes();
        for group in packet.chunks_exact(self.order.len() * sample_bytes) {
            let start = frame.len();
            frame.resize(start + self.group_bytes(), 0);
            for (sample, place) in group.chunks_exact(sample_bytes).zip(self.order) {
                let place = start + place * sample_bytes;
                if let Some(target) = frame.get_mut(place..place + sample_bytes) {
                    target.copy_from_slice(sample);
                }
            }
        }
    }
}

pub(in crate::containers) fn open(input: Input<'_>) -> Result<Box<dyn Demuxer + '_>> {
    pcm_frames::open::<BluRay>(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_order_is_a_permutation_of_its_channels() {
        let formats = (0..=u8::MAX).filter_map(|channels| BluRay::parse([channels, 0xc0]));
        let mut count = 0;
        for format in formats {
            let mut order = format.order.to_vec();
            assert_eq!(order.len(), usize::from(format.channels.count()));
            order.sort_unstable();
            assert!(order.into_iter().eq(0..format.order.len()));
            count += 1;
        }
        assert_eq!(count, 10 * 3);
    }
}
