//! PCM of studios and broadcasts (SMPTE ST 302): pairs of channels at 48 kHz, each sample with the four bits that AES3 sends along, packed without gaps and with the lowest bit first.

use alloc::{boxed::Box, vec::Vec};

use super::pcm_frames::{self, FrameFormat};
use crate::{containers::Demuxer, error::Result, input::Input, samples::Channels};

const SAMPLE_RATE: u32 = 48_000;
/// Validity, a bit for the user, the state of the channel, and whether a block of AES3 begins.
const FLAG_BITS: u8 = 4;
const CHANNELS_OF_PAIR: usize = 2;
/// Of samples with 20 and 24 bits, once they are unpacked.
const LONG_BYTES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Studio {
    pairs: u8,
    /// Number of the first channel, when a program has more than one stream of them.
    first_channel: u8,
    bits: u8,
}

impl Studio {
    const fn word_bits(self) -> u8 {
        self.bits + FLAG_BITS
    }

    const fn pair_bytes(self) -> usize {
        self.word_bits() as usize * CHANNELS_OF_PAIR / 8
    }

    const fn sample_bytes(self) -> usize {
        self.bits.div_ceil(8) as usize
    }

    /// Unused bits below an unpacked sample.
    const fn shift(self) -> usize {
        self.sample_bytes() * 8 - self.bits as usize
    }
}

impl FrameFormat for Studio {
    const IS_LIKE_SILENCE: bool = true;
    const LOOK_FRAMES: usize = 8;

    fn parse(mark: [u8; 2]) -> Option<Self> {
        const RESERVED: u16 = 0x000f;
        let mark = u16::from_be_bytes(mark);
        let bits = match mark >> 4 & 0b11 {
            0 => 16,
            1 => 20,
            2 => 24,
            _ => return None,
        };
        (mark & RESERVED == 0).then_some(Self {
            pairs: (mark >> 14) as u8 + 1,
            first_channel: (mark >> 6) as u8,
            bits,
        })
    }

    /// The standard does not name their loudspeakers.
    fn channels(self) -> Channels {
        Channels::new(u16::from(self.pairs) * CHANNELS_OF_PAIR as u16)
    }

    fn sample_rate(self) -> u32 {
        SAMPLE_RATE
    }

    fn bits(self) -> u8 {
        self.bits
    }

    fn group_bytes(self) -> usize {
        usize::from(self.pairs) * self.pair_bytes()
    }

    fn unpack(self, frame: &[u8]) -> Vec<u8> {
        let bytes = self.sample_bytes();
        let mut out = Vec::with_capacity(frame.len());
        for pair in frame.chunks_exact(self.pair_bytes()) {
            let words = pair
                .iter()
                .rev()
                .fold(0_u64, |words, byte| words << 8 | u64::from(byte.reverse_bits()));
            for word in [words, words >> self.word_bits()] {
                let sample = (word as u32 & ((1 << self.bits) - 1)) << self.shift();
                let [_, all @ ..] = sample.to_be_bytes();
                out.extend_from_slice(all.get(LONG_BYTES - bytes..).unwrap_or_default());
            }
        }
        out
    }

    #[cfg(all(feature = "repair", feature = "pcm"))]
    fn pack(self, packet: &[u8], position: u64, frame: &mut Vec<u8>) {
        /// Samples of a block of AES3.
        const BLOCK: u64 = 192;
        let start_of_block = 1_u64 << (self.word_bits() - 1);
        let bytes = self.sample_bytes();
        let groups = packet.chunks_exact(usize::from(self.pairs) * CHANNELS_OF_PAIR * bytes);
        for (group, position) in groups.zip(position..) {
            let flag = if position.is_multiple_of(BLOCK) {
                start_of_block
            } else {
                0
            };
            for pair in group.chunks_exact(CHANNELS_OF_PAIR * bytes) {
                let word = |sample: &[u8]| {
                    let sample = sample.iter().fold(0, |value, &byte| value << 8 | u64::from(byte));
                    sample >> self.shift()
                };
                let (first, second) = pair.split_at(bytes);
                let words = word(first) | flag | word(second) << self.word_bits();
                let words = words.to_le_bytes().map(u8::reverse_bits);
                frame.extend_from_slice(words.get(..self.pair_bytes()).unwrap_or_default());
            }
        }
    }

    /// Dolby E and other coded sound looks like PCM until bursts are found, as SMPTE ST 337 describes them, whose two first words stand in both channels of a pair or behind each other in one channel.
    fn other_sound(self, packets: &[Vec<u8>]) -> Option<&'static str> {
        /// Words of 16, 20 and 24 bits, at the upper end of 24 bits.
        const PREAMBLES: [[u32; 2]; 3] = [[0xf8_7200, 0x4e_1f00], [0x6f_8720, 0x54_e1f0], [0x96_f872, 0xa5_4e1f]];
        const SURE_BURSTS: usize = 2;
        let channels = usize::from(self.pairs) * CHANNELS_OF_PAIR;
        let bytes = self.sample_bytes();
        let samples: Vec<u32> = packets
            .iter()
            .flat_map(|packet| packet.chunks_exact(bytes))
            .map(|sample| {
                let value = sample.iter().fold(0, |value, &byte| value << 8 | u32::from(byte));
                value << ((LONG_BYTES - bytes) * 8)
            })
            .collect();
        let bursts = samples.iter().enumerate().filter(|&(place, &first)| {
            let is_second = |distance: usize| {
                let second = samples.get(place + distance);
                second.is_some_and(|&second| PREAMBLES.contains(&[first, second]))
            };
            is_second(channels) || place.is_multiple_of(CHANNELS_OF_PAIR) && is_second(1)
        });
        let is_coded = bursts.count() >= SURE_BURSTS.min(packets.len().max(1));
        is_coded.then_some("coded sound (SMPTE ST 337)")
    }
}

pub(in crate::containers) fn open(input: Input<'_>) -> Result<Box<dyn Demuxer + '_>> {
    pcm_frames::open::<Studio>(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEREO: Studio = Studio {
        pairs: 1,
        first_channel: 0,
        bits: 16,
    };

    #[test]
    fn headers_tell_the_format() {
        assert_eq!(Studio::parse([0, 0]), Some(STEREO));
        let all = Studio {
            pairs: 4,
            first_channel: 8,
            bits: 24,
        };
        assert_eq!(Studio::parse([0xc2, 0x20]), Some(all));
        assert_eq!((all.group_bytes(), all.channels().count()), (28, 8));
        assert_eq!(Studio::parse([0, 0x30]), None);
        assert_eq!(Studio::parse([0, 0x01]), None);
    }

    #[test]
    fn samples_begin_with_their_lowest_bit() {
        // 1 and -2 with all flags set.
        assert_eq!(STEREO.unpack(&[0x80, 0x00, 0xf7, 0xff, 0xff]), [0, 1, 0xff, 0xfe]);
        let middle = Studio { bits: 20, ..STEREO };
        assert_eq!(
            middle.unpack(&[0x80, 0x00, 0x0f, 0x7f, 0xff, 0xf0]),
            [0, 0, 0x10, 0xff, 0xff, 0xe0]
        );
        let long = Studio { bits: 24, ..STEREO };
        assert_eq!(
            long.unpack(&[0x80, 0x00, 0x00, 0x07, 0xff, 0xff, 0xf0]),
            [0, 0, 1, 0xff, 0xff, 0xfe]
        );
    }

    #[cfg(all(feature = "repair", feature = "pcm"))]
    #[test]
    fn packed_samples_come_back() {
        for (pairs, bits) in [(1, 16), (2, 20), (4, 24)] {
            let format = Studio {
                pairs,
                first_channel: 0,
                bits,
            };
            let sample_bytes = usize::from(pairs) * CHANNELS_OF_PAIR * format.sample_bytes();
            let mut packet: Vec<u8> = (0..sample_bytes * 200).map(|index| (index * 37 % 251) as u8).collect();
            if bits == 20 {
                packet.iter_mut().skip(2).step_by(3).for_each(|low| *low &= 0xf0);
            }
            let mut frame = Vec::new();
            format.pack(&packet, 190, &mut frame);
            assert_eq!(frame.len(), 200 * format.group_bytes());
            assert_eq!(format.unpack(&frame), packet);
        }
        let mut frame = Vec::new();
        STEREO.pack(&[0; 4 * 193], 0, &mut frame);
        // As ffmpeg writes silence.
        assert_eq!(frame[..5], [0, 0, 0x10, 0, 0]);
        assert_eq!(frame[192 * 5..], [0, 0, 0x10, 0, 0]);
        assert_eq!(frame.iter().filter(|&&byte| byte != 0).count(), 2);
    }

    #[test]
    fn coded_sound_is_no_pcm() {
        let burst = |bits: u8, words: [u32; 2], is_in_one_channel: bool| {
            let format = Studio { bits, ..STEREO };
            let mut packet = Vec::new();
            for word in words {
                let word = word.to_be_bytes();
                packet.extend_from_slice(&word[1..=format.sample_bytes()]);
                if is_in_one_channel {
                    packet.extend_from_slice(&[0, 0, 1][..format.sample_bytes()]);
                }
            }
            packet.resize(600, 1);
            format.other_sound(&[packet.clone(), packet]).is_some()
        };
        for is_in_one_channel in [false, true] {
            assert!(burst(16, [0xf8_7200, 0x4e_1f00], is_in_one_channel));
            assert!(burst(20, [0x6f_8720, 0x54_e1f0], is_in_one_channel));
            assert!(burst(24, [0x96_f872, 0xa5_4e1f], is_in_one_channel));
            assert!(!burst(24, [0x96_f872, 0xa5_4e1e], is_in_one_channel));
        }
        assert!(STEREO.other_sound(&[]).is_none());
    }
}
