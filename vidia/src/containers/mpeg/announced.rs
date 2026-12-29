//! What the frames of sound tell about it, as neither tables nor packets of MPEG streams do.

use std::{collections::BTreeMap, ops::RangeInclusive};

use crate::{codecs::aac, media::AudioCodec};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Announced {
    pub(super) rate: u32,
    /// Zero when only the sound itself tells.
    pub(super) channels: u16,
}

/// Counts what packets announce. One that does not begin with a frame may look like a header by chance, so the most
/// frequent answer is taken.
#[derive(Debug, Default)]
pub(super) struct Announcements(BTreeMap<Announced, u32>);

impl Announcements {
    /// `private` is the number of a private stream of a DVD.
    pub(super) fn observe(&mut self, codec: AudioCodec, private: Option<u8>, packet: &[u8]) {
        if let Some(announced) = Announced::read(codec, private, packet) {
            *self.0.entry(announced).or_default() += 1;
        }
    }

    pub(super) fn most_frequent(&self) -> Option<Announced> {
        self.0.iter().max_by_key(|&(_, count)| *count).map(|(&found, _)| found)
    }
}

/// The first frame that begins in a packet of a DVD: number of the stream, count of frames and place of the first one, from 1 on.
fn frame_of_dvd(packet: &[u8]) -> Option<&[u8]> {
    let (&[_, _, high, low], sound) = packet.split_first_chunk()?;
    sound.get(usize::from(u16::from_be_bytes([high, low])).checked_sub(1)?..)
}

/// The start of a frame, whose fields may begin at any bit.
struct Bits {
    word: u128,
    at: u32,
}

impl Bits {
    fn new(frame: &[u8]) -> Option<Self> {
        Some(Self {
            word: u128::from_be_bytes(*frame.first_chunk()?),
            at: 0,
        })
    }

    /// Zeros behind the end.
    fn take(&mut self, count: u32) -> u32 {
        let rest = self.word.checked_shl(self.at).unwrap_or(0);
        self.at += count;
        rest.checked_shr(u128::BITS - count).unwrap_or(0) as u32
    }
}

impl Announced {
    fn read(codec: AudioCodec, private: Option<u8>, packet: &[u8]) -> Option<Self> {
        const DTS_OF_DVD: RangeInclusive<u8> = 0x88..=0x8F;
        const PCM_OF_DVD: RangeInclusive<u8> = 0xA0..=0xA7;
        match codec {
            AudioCodec::AacStream => Self::of_adts(packet),
            AudioCodec::Ac3Stream => Self::of_ac3(packet),
            AudioCodec::Ac3Dvd => Self::of_ac3(frame_of_dvd(packet)?),
            AudioCodec::MpegStream | AudioCodec::Other => match private {
                Some(number) if DTS_OF_DVD.contains(&number) => Self::of_dts(frame_of_dvd(packet)?),
                Some(number) if PCM_OF_DVD.contains(&number) => Self::of_pcm(packet),
                _ => Self::of_mpeg(packet)
                    .or_else(|| Self::of_dts(packet))
                    .or_else(|| Self::of_latm(packet)),
            },
            AudioCodec::Opus => Self::of_opus(packet),
            AudioCodec::Aac
            | AudioCodec::Ac3
            | AudioCodec::Flac
            | AudioCodec::Mpeg
            | AudioCodec::Vorbis
            | AudioCodec::Dts => None,
        }
    }

    /// Whether the packet begins with a frame of AAC.
    #[cfg(feature = "mpegps")]
    pub(super) fn is_adts(packet: &[u8]) -> bool {
        Self::of_adts(packet).is_some()
    }

    /// `adts_fixed_header`, ISO/IEC 14496-3 section 1.A.2.2.1.
    fn of_adts(frame: &[u8]) -> Option<Self> {
        let &[0xFF, flags, format, more, ..] = frame else {
            return None;
        };
        if flags >> 4 != 0xF || flags >> 1 & 3 != 0 {
            return None;
        }
        Some(Self {
            rate: *aac::RATES.get(usize::from(format >> 2 & 0xF))?,
            channels: aac::channels((format & 1) << 2 | more >> 6),
        })
    }

    /// `AudioSyncStream` with an `AudioMuxElement` that describes its only layer, ISO/IEC 14496-3 sections 1.7.2 and 1.7.3.
    fn of_latm(packet: &[u8]) -> Option<Self> {
        const SYNC: u32 = 0x2B7;
        const LENGTH_BITS: u32 = 13;
        const SUB_FRAMES_BITS: u32 = 6;
        /// `useSameStreamMux`, `audioMuxVersion` and `allStreamsSameTimeFraming`.
        const NEW_AND_SIMPLE: u32 = 0b001;
        const LONG_TYPE: u32 = 31;
        const RATE_IN_FULL: u32 = 15;
        const MOST_CHANNELS: u32 = 7;
        let mut bits = Bits::new(packet)?;
        if bits.take(11) != SYNC {
            return None;
        }
        bits.take(LENGTH_BITS);
        if bits.take(3) != NEW_AND_SIMPLE {
            return None;
        }
        bits.take(SUB_FRAMES_BITS);
        let (more_programs, more_layers) = (bits.take(4), bits.take(3));
        if (more_programs, more_layers) != (0, 0) {
            return None;
        }
        if bits.take(5) == LONG_TYPE {
            bits.take(6);
        }
        let rate = match bits.take(4) {
            RATE_IN_FULL => bits.take(24),
            index => *aac::RATES.get(index as usize)?,
        };
        let configuration = Some(bits.take(4)).filter(|&channels| channels <= MOST_CHANNELS)?;
        Some(Self {
            rate,
            channels: aac::channels(configuration as u8),
        })
    }

    /// Behind the `opus_control_header` that packets of Opus have in MPEG-TS. Only mono and stereo: more channels are several streams,
    /// whose number a descriptor tells.
    fn of_opus(packet: &[u8]) -> Option<Self> {
        const RATE: u32 = 48_000;
        const MARK: [u8; 2] = [0x7F, 0xE0];
        const TRIMS: [u8; 2] = [0x10, 0x08];
        const HAS_EXTENSION: u8 = 0x04;
        const TRIM_BYTES: usize = 2;
        const STEREO: u8 = 0x04;
        let (&[first, flags], rest) = packet.split_first_chunk()?;
        if first != MARK[0] || flags & MARK[1] != MARK[1] || flags & HAS_EXTENSION != 0 {
            return None;
        }
        let size = 1 + rest.iter().take_while(|&&byte| byte == u8::MAX).count();
        let trims = TRIMS.iter().filter(|&&trim| flags & trim != 0).count() * TRIM_BYTES;
        let kind = rest.get(size + trims)?;
        Some(Self {
            rate: RATE,
            channels: if kind & STEREO == 0 { 1 } else { 2 },
        })
    }

    /// The core of a frame of DTS, ETSI TS 102 114 section 5.3.1.
    fn of_dts(frame: &[u8]) -> Option<Self> {
        const SYNC: u32 = 0x7FFE_8001;
        /// Kind and length of the frame, up to `AMODE`.
        const BEFORE_CHANNELS_BITS: u32 = 28;
        /// From `RATE` to `ASPF`.
        const BEFORE_LOW_BITS: u32 = 15;
        /// By `SFREQ`, zero for those that are not in use.
        const RATES: [u32; 16] = [
            0, 8000, 16_000, 32_000, 0, 0, 11_025, 22_050, 44_100, 0, 0, 12_000, 24_000, 48_000, 0, 0,
        ];
        /// By `AMODE`; larger ones are defined by whoever uses them.
        const CHANNELS: [u16; 16] = [1, 2, 2, 2, 2, 3, 3, 4, 4, 5, 6, 6, 6, 7, 8, 8];
        let mut bits = Bits::new(frame)?;
        if bits.take(32) != SYNC {
            return None;
        }
        bits.take(BEFORE_CHANNELS_BITS);
        let channels = *CHANNELS.get(bits.take(6) as usize)?;
        let rate = *RATES.get(bits.take(4) as usize)?;
        bits.take(BEFORE_LOW_BITS);
        let has_low = match bits.take(2) {
            0 => 0,
            1 | 2 => 1,
            _ => return None,
        };
        (rate > 0).then_some(Self {
            rate,
            channels: channels + has_low,
        })
    }

    /// Uncompressed sound of a DVD, described behind the place of its first frame and a byte about how to play it.
    fn of_pcm(packet: &[u8]) -> Option<Self> {
        const RATES: [u32; 4] = [48_000, 96_000, 44_100, 32_000];
        let &[_, _, _, _, _, format, ..] = packet else {
            return None;
        };
        Some(Self {
            rate: *RATES.get(usize::from(format >> 4 & 3))?,
            channels: (format & 7) as u16 + 1,
        })
    }

    /// `header` of ISO/IEC 11172-3 section 2.4.1.3, and of 13818-3 with its lower rates.
    fn of_mpeg(frame: &[u8]) -> Option<Self> {
        const RATES: [u32; 3] = [44_100, 48_000, 32_000];
        const FREE_BIT_RATE: u8 = 0;
        const NO_BIT_RATE: u8 = 0xF;
        const NO_LAYER: u8 = 0;
        const MONO: u8 = 3;
        let &[0xFF, flags, rates, mode, ..] = frame else {
            return None;
        };
        if flags >> 5 != 0b111 || flags >> 1 & 3 == NO_LAYER || matches!(rates >> 4, FREE_BIT_RATE | NO_BIT_RATE) {
            return None;
        }
        let slower = match flags >> 3 & 3 {
            0b11 => 1,
            0b10 => 2,
            0b00 => 4,
            _ => return None,
        };
        Some(Self {
            rate: RATES.get(usize::from(rates >> 2 & 3))? / slower,
            channels: if mode >> 6 == MONO { 1 } else { 2 },
        })
    }

    /// `syncinfo` and `bsi` of ETSI TS 102 366, sections 4.3 and E.1.2.
    fn of_ac3(frame: &[u8]) -> Option<Self> {
        const RATES: [u32; 3] = [48_000, 44_100, 32_000];
        /// By `acmod`, without the one for low frequencies.
        const CHANNELS: [u16; 8] = [2, 1, 2, 3, 3, 4, 4, 5];
        const NEWEST_AC3: u8 = 10;
        const NEWEST_ENHANCED: u8 = 16;
        const STEREO: u8 = 2;
        let &[0x0B, 0x77, kind, _, codes, version, modes, more, ..] = frame else {
            return None;
        };
        let version = version >> 3;
        let rate = RATES.get(usize::from(codes >> 6)).copied();
        if version > NEWEST_ENHANCED {
            return None;
        }
        if version > NEWEST_AC3 {
            // others add channels to the first stream
            const FIRST_INDEPENDENT: u8 = 0;
            if kind >> 3 != FIRST_INDEPENDENT {
                return None;
            }
            let rate = match rate {
                Some(rate) => rate,
                None => RATES.get(usize::from(codes >> 4 & 3))? / 2,
            };
            let channels = CHANNELS.get(usize::from(codes >> 1 & 7))? + u16::from(codes & 1);
            return Some(Self { rate, channels });
        }
        let mode = modes >> 5;
        let has_center = mode & 1 != 0 && mode != 1;
        let has_surround = mode & 4 != 0;
        // each level of mixing down takes two bits behind the mode, then comes the one for low frequencies
        let levels = u32::from(has_center) + u32::from(has_surround) + u32::from(mode == STEREO);
        let bits = u16::from_be_bytes([modes, more]);
        let has_low = bits << (3 + 2 * levels) >> 15;
        Some(Self {
            rate: rate?,
            channels: CHANNELS.get(usize::from(mode))? + has_low,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[expect(clippy::unnecessary_wraps, reason = "it is compared with what may not be found")]
    const fn announced(rate: u32, channels: u16) -> Option<Announced> {
        Some(Announced { rate, channels })
    }

    #[test]
    fn opus_has_a_header_with_its_length_in_front() {
        let read = |packet: &[u8]| Announced::read(AudioCodec::Opus, None, packet);
        assert_eq!(read(&[0x7F, 0xF0, 0xD4, 0x01, 0x38, 0xFC, 0x7F]), announced(48_000, 2));
        assert_eq!(read(&[0x7F, 0xE0, 0xFF, 0x05, 0xF8]), announced(48_000, 1));
        assert_eq!(read(&[0x7F, 0xE0, 0xFF]), None);
        assert_eq!(read(&[0xFC, 0x7F, 0xE0]), None);
    }

    #[test]
    fn headers_of_every_kind() {
        let read = |codec, packet: &[u8]| Announced::read(codec, None, packet);
        assert_eq!(
            read(AudioCodec::AacStream, &[0xFF, 0xF1, 0x50, 0x80, 0, 0]),
            announced(44_100, 2)
        );
        assert_eq!(read(AudioCodec::Other, &[0xFF, 0xFD, 0xA4, 0xC0]), announced(48_000, 1));
        assert_eq!(read(AudioCodec::Other, &[0xFF, 0xF3, 0x80, 0x00]), announced(22_050, 2));
        assert_eq!(read(AudioCodec::Other, &[0xFF, 0xFD, 0xF4, 0xC0]), None);
        assert_eq!(read(AudioCodec::Aac, &[0xFF, 0xF1, 0x50, 0x80]), None);
    }

    #[test]
    fn channels_of_ac3() {
        // three in front, two behind and one for low frequencies
        let surround = [0x0B, 0x77, 0, 0, 0x1C, 8 << 3, 0b1110_0001, 0];
        assert_eq!(Announced::of_ac3(&surround), announced(48_000, 6));
        let stereo = [0x0B, 0x77, 0, 0, 0x54, 8 << 3, 0b0100_0000, 0];
        assert_eq!(Announced::of_ac3(&stereo), announced(44_100, 2));
        let enhanced = [0x0B, 0x77, 0, 0xFF, 0b0011_1111, 16 << 3, 0, 0];
        assert_eq!(Announced::of_ac3(&enhanced), announced(48_000, 6));
        let on_dvd = [&[0x80, 1, 0, 3, 7, 7][..], &surround].concat();
        assert_eq!(
            Announced::read(AudioCodec::Ac3Dvd, Some(0x80), &on_dvd),
            announced(48_000, 6)
        );
    }

    #[test]
    fn dts_and_uncompressed_sound() {
        // two channels in front, two behind, one in the middle and one for low frequencies
        let mut frame = [0; 16];
        frame[..11].copy_from_slice(&[0x7F, 0xFE, 0x80, 0x01, 0xFC, 0x3C, 0x7D, 0xB2, 0x77, 0, 0x02]);
        assert_eq!(Announced::of_dts(&frame), announced(48_000, 6));
        let read = |number, packet: &[u8]| Announced::read(AudioCodec::Other, Some(number), packet);
        assert_eq!(
            read(0x88, &[&[0x88, 1, 0, 2, 9][..], &frame].concat()),
            announced(48_000, 6)
        );
        assert_eq!(Announced::read(AudioCodec::Other, None, &frame), announced(48_000, 6));
        assert_eq!(read(0xA0, &[0xA0, 7, 0, 4, 0, 0b0001_0001, 0x80]), announced(96_000, 2));
    }

    #[test]
    fn aac_in_latm_describes_itself() {
        // sync and length, then 0 0 1, 000000, 0000, 000, type 2, rate 3, 2 channels
        let mut packet = vec![0x56, 0xE0, 0x40, 0b0010_0000, 0b0000_0000, 0b0001_0001, 0b1001_0000];
        packet.resize(80, 0);
        assert_eq!(Announced::read(AudioCodec::Other, None, &packet), announced(48_000, 2));
        packet[3] |= 0x80;
        assert_eq!(Announced::read(AudioCodec::Other, None, &packet), None);
    }

    #[test]
    fn chance_loses_against_the_rest() {
        let mut found = Announcements::default();
        for frame in [
            [0xFF, 0xFD, 0xA8, 0xC0],
            [0xFF, 0xFD, 0xA4, 0x00],
            [0xFF, 0xFD, 0xA4, 0x00],
        ] {
            found.observe(AudioCodec::Other, None, &frame);
        }
        assert_eq!(found.most_frequent(), announced(48_000, 2));
    }
}
