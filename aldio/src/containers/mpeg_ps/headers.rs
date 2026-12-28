//! Headers of packs and packets, and what the first bytes of a packet tell about its sound.

use super::{Codec, FIRST_SOUND, LAST_SOUND, PACK, PACKET_START_BYTES, PREFIX, PREFIX_BYTES, PRIVATE, SYSTEM, music};
use crate::containers::{dvd_pcm, mpeg_ts::time_of_unit};

/// Of PCM whose samples lie one behind the other.
pub(super) const SHORTEST_BITS: u8 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Known(Codec),
    /// Of DVDs.
    Pcm {
        bits: u8,
        sample_rate: u32,
        channels: u8,
        /// Of DVD-Audio, whose packets have other fields.
        is_of_music: bool,
    },
    Other(&'static str),
}

impl Kind {
    /// `fields` are what stands in front of PCM.
    fn of_pcm(fields: &[u8]) -> Self {
        let &[_, _, _, _, _, format, ..] = fields else {
            return Self::Other("PCM");
        };
        let channels = (format & 7) + 1;
        let bits = match format >> 6 {
            0 => SHORTEST_BITS,
            1 => dvd_pcm::SHORT_BITS,
            2 => dvd_pcm::LONG_BITS,
            _ => return Self::Other("PCM with an unknown number of bits"),
        };
        if bits > SHORTEST_BITS && channels > 2 {
            return Self::Other("PCM with more than 16 bits and two channels");
        }
        Self::Pcm {
            bits,
            sample_rate: match format >> 4 & 3 {
                0 => 48_000,
                1 => 96_000,
                2 => 44_100,
                _ => 32_000,
            },
            channels,
            is_of_music: false,
        }
    }

    /// A stream with a higher one is played instead of others in front of it.
    pub(super) const fn rank(self) -> u8 {
        match self {
            Self::Other(_) => 0,
            // Never decoded.
            Self::Known(Codec::Dts) => 1,
            Self::Known(_) | Self::Pcm { .. } => 2,
        }
    }

    pub(super) const fn is_known(self) -> bool {
        !matches!(self, Self::Other(_))
    }
}

/// A stream by its code and, when it is private, by its own first byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Id {
    pub(super) code: u8,
    pub(super) private: Option<u8>,
}

/// The header of a packet.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Header {
    /// From the code to the sound.
    pub(super) bytes: usize,
    /// Of the first frame that begins in the packet, in units of 1/90 000 s.
    pub(super) time: Option<u64>,
    pub(super) is_scrambled: bool,
}

impl Header {
    /// `None` when the fields make no sense.
    pub(super) fn parse(packet: &[u8]) -> Option<Self> {
        const FLAGS_BYTES: usize = 3;
        const TIME_BYTES: usize = 5;
        let rest = packet.get(PACKET_START_BYTES..)?;
        let &first = rest.first()?;
        if first >> 6 != 0b10 {
            return Self::parse_old(rest);
        }
        let &[_, flags, more] = rest.first_chunk::<FLAGS_BYTES>()?;
        let time = rest.get(FLAGS_BYTES..).and_then(|rest| rest.first_chunk());
        let has_time = flags & 0x80 != 0 && usize::from(more) >= TIME_BYTES;
        Some(Self {
            bytes: PACKET_START_BYTES + FLAGS_BYTES + usize::from(more),
            time: time.filter(|_| has_time).map(|&time| time_of_unit(time)),
            is_scrambled: first >> 4 & 3 != 0,
        })
    }

    /// Of MPEG-1: filler, the size of a buffer and times, all of which may be missing.
    fn parse_old(rest: &[u8]) -> Option<Self> {
        const MOST_FILLER: usize = 16;
        const FILLER: u8 = 0xff;
        const NO_TIME: u8 = 0x0f;
        let mut place = rest.iter().take_while(|&&byte| byte == FILLER).count();
        if place > MOST_FILLER {
            return None;
        }
        if rest.get(place)? >> 6 == 0b01 {
            place += 2;
        }
        let &mark = rest.get(place)?;
        let (time_bytes, has_time) = match mark >> 4 {
            0b0010 => (5, true),
            0b0011 => (10, true),
            _ if mark == NO_TIME => (1, false),
            _ => return None,
        };
        let time = rest.get(place..).and_then(|rest| rest.first_chunk());
        Some(Self {
            bytes: PACKET_START_BYTES + place + time_bytes,
            time: time.filter(|_| has_time).map(|&time| time_of_unit(time)),
            is_scrambled: false,
        })
    }
}

/// Length of the header of a pack, `None` when it is none.
pub(super) fn pack_bytes(data: &[u8]) -> Option<usize> {
    const OLD_BYTES: usize = 12;
    const BYTES: usize = 14;
    const FILLER_MASK: u8 = 7;
    if data.get(..PREFIX_BYTES)? != [0, 0, 1, PACK] {
        return None;
    }
    match data.get(PREFIX_BYTES)? {
        mark if mark >> 6 == 0b01 => Some(BYTES + usize::from(data.get(BYTES - 1)? & FILLER_MASK)),
        mark if mark >> 4 == 0b0010 => Some(OLD_BYTES),
        _ => None,
    }
}

/// Length of a pack or packet, as far as it tells one.
pub(super) fn told_bytes(data: &[u8]) -> Option<usize> {
    if data.get(PREFIX.len()) == Some(&PACK) {
        return pack_bytes(data);
    }
    let len = data.get(PREFIX_BYTES..)?.first_chunk()?;
    Some(PACKET_START_BYTES + usize::from(u16::from_be_bytes(*len)))
}

/// The first pack in the middle of something from which packets lead to the next pack or packet.
pub(super) fn find_chain(data: &[u8]) -> Option<usize> {
    const CHAIN: usize = 3;
    let is_chain = |start: usize| {
        let mut place = start;
        (0..CHAIN).all(|_| {
            let rest = data.get(place..).unwrap_or_default();
            let is_known = rest.starts_with(&PREFIX) && rest.get(PREFIX.len()).is_some_and(|&code| code >= PACK);
            let bytes = told_bytes(rest).filter(|_| is_known);
            place += bytes.unwrap_or(0);
            bytes.is_some()
        })
    };
    memchr::memmem::find_iter(data, &[0, 0, 1, PACK]).find(|&place| is_chain(place))
}

/// Whether the description of all streams follows a pack, with which whole files begin.
pub(super) fn has_description(pack: &[u8]) -> bool {
    let behind = pack_bytes(pack).and_then(|bytes| pack.get(bytes..));
    behind.is_some_and(|behind| behind.starts_with(&[0, 0, 1, SYSTEM]))
}

/// The kind of the sound in a packet and the bytes in front of it. `None` for streams that are no sound. What is MLP is not told here, see [`music::guess`].
pub(super) fn sound_in(code: u8, body: &[u8]) -> Option<(Id, Kind, usize)> {
    /// The kind, the number of frames and where the first one begins.
    const PRIVATE_BYTES: usize = 4;
    /// The same with the format of the samples.
    const PCM_BYTES: usize = 7;
    let private = |kind: Kind| {
        let id = Id {
            code,
            private: body.first().copied(),
        };
        let bytes = if matches!(kind, Kind::Pcm { .. }) {
            PCM_BYTES
        } else {
            PRIVATE_BYTES
        };
        Some((id, kind, bytes))
    };
    if let Some((kind, bytes)) = music::pcm(body).filter(|_| code == PRIVATE) {
        return private(kind).map(|(id, kind, _)| (id, kind, bytes));
    }
    match (code, body) {
        (PRIVATE, [0x80..=0x87 | 0xc0..=0xcf, ..]) => private(Kind::Known(Codec::Ac3)),
        (PRIVATE, [0x88..=0x9f, ..]) => private(Kind::Known(Codec::Dts)),
        (PRIVATE, [0xa0..=0xaf, ..]) => private(Kind::of_pcm(body)),
        (PRIVATE, [0xb0..=0xbf, ..]) => private(Kind::Other("TrueHD")),
        (FIRST_SOUND..=LAST_SOUND, _) => {
            let is_adts = matches!(body, [0xff, second, ..] if second & 0xf6 == 0xf0);
            let codec = if is_adts { Codec::Adts } else { Codec::Mpeg };
            Some((Id { code, private: None }, Kind::Known(codec), 0))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_of_both_versions() {
        let time = [0x21, 0, 1, 7, 0xd1];
        let new = [&[0, 0, 1, 0xc0, 0, 20, 0x80, 0x80, 5][..], &time].concat();
        let expected = Header {
            bytes: 14,
            time: Some(1000),
            is_scrambled: false,
        };
        assert_eq!(Header::parse(&new).unwrap(), expected);
        let old = [&[0, 0, 1, 0xc0, 0, 20, 0xff, 0xff, 0x60, 0x20][..], &time].concat();
        assert_eq!(Header::parse(&old).unwrap(), Header { bytes: 15, ..expected });
        let without = Header::parse(&[0, 0, 1, 0xc0, 0, 20, 0x0f, 1]).unwrap();
        assert_eq!((without.bytes, without.time), (7, None));
        assert_eq!(Header::parse(&[0, 0, 1, 0xc0, 0, 20, 0x70]), None);
    }

    #[test]
    fn pcm_tells_its_format() {
        let format = Kind::of_pcm(&[0xa0, 7, 0, 4, 0x0c, 0x21, 0x80]);
        let expected = |bits, sample_rate| Kind::Pcm {
            bits,
            sample_rate,
            channels: 2,
            is_of_music: false,
        };
        assert_eq!(format, expected(16, 44_100));
        assert_eq!(Kind::of_pcm(&[0xa0, 7, 0, 4, 0x0c, 0x81, 0x80]), expected(24, 48_000));
        assert_eq!(Kind::of_pcm(&[0xa0, 7, 0, 4, 0x0c, 0x51, 0x80]), expected(20, 96_000));
        assert!(!Kind::of_pcm(&[0xa0, 7, 0, 4, 0x0c, 0x85, 0x80]).is_known());
        assert!(!Kind::of_pcm(&[0xa0, 7, 0, 4, 0x0c, 0xc1, 0x80]).is_known());
        assert!(!Kind::of_pcm(&[0xa0]).is_known());
    }
}
