//! Sound of DVD-Audio, whose packets have other fields in front of it than those of films: PCM in the streams 0xa0 and MLP in the streams 0xa1, a number that films give to PCM as well.

use alloc::vec::Vec;

use super::{SHORTEST_BITS, headers::Kind};
use crate::containers::dvd_pcm;

/// The kind, a number that counts the packets, and the length of what follows them.
const LEAD_BYTES: usize = 4;
/// The first unit counts from the last byte of its own place.
pub(super) const BEHIND_PLACE: usize = LEAD_BYTES + 1;
pub(super) const PCM_BYTES: usize = 12;
pub(super) const MLP_BYTES: usize = 10;
pub(super) const PCM: u8 = 0xa0;
pub(super) const MLP: u8 = 0xa1;
/// In the place of a second group of channels.
const NO_GROUP: u8 = 0xf;
/// The packets are counted with five bits.
const MOST_NUMBER: u8 = 0x1f;
/// The gain of films, neither louder nor quieter.
const SAME_GAIN: u8 = 0x80;
/// Arrangements of the channels with a single group. All others have two, which may even differ in their sample rates.
const ARRANGEMENTS_OF_ONE: [u8; 2] = [0, 1];
const LAST_ARRANGEMENT: u8 = 20;

const fn bits_of(code: u8) -> Option<u8> {
    match code {
        0 => Some(SHORTEST_BITS),
        1 => Some(dvd_pcm::SHORT_BITS),
        2 => Some(dvd_pcm::LONG_BITS),
        _ => None,
    }
}

const fn rate_of(code: u8) -> Option<u32> {
    match code {
        0..=2 => Some(48_000 << code),
        8..=10 => Some(44_100 << (code - 8)),
        _ => None,
    }
}

/// Samples of a channel in a unit of PCM.
#[cfg(feature = "repair")]
pub(super) const fn unit_samples(sample_rate: u32) -> u64 {
    const AT_USUAL_RATE: u64 = 40;
    AT_USUAL_RATE
        * match sample_rate / 44_100 {
            0 => 1,
            factor => factor as u64,
        }
}

fn lead_bytes(body: &[u8]) -> Option<usize> {
    match *body {
        [_, number, 0, more, ..] if number <= MOST_NUMBER => Some(LEAD_BYTES + usize::from(more)),
        _ => None,
    }
}

/// The format and the length of all fields. `None` when they are not those of a disc of music; sound of a film looks like them only by a chance of one in millions.
pub(super) fn pcm(body: &[u8]) -> Option<(Kind, usize)> {
    let bytes = lead_bytes(body)?;
    let &[
        PCM,
        _,
        _,
        _,
        _,
        _,
        _,
        bits,
        rates,
        0,
        arrangement @ 0..=LAST_ARRANGEMENT,
        _,
        ..,
    ] = body
    else {
        return None;
    };
    let (sample_rate, bits, others) = (rate_of(rates >> 4)?, bits_of(bits >> 4)?, [bits & 0xf, rates & 0xf]);
    if bytes < PCM_BYTES {
        return None;
    }
    if ARRANGEMENTS_OF_ONE.contains(&arrangement) {
        let kind = Kind::Pcm {
            bits,
            sample_rate,
            channels: arrangement + 1,
            is_of_music: true,
        };
        return (others == [NO_GROUP; 2]).then_some((kind, bytes));
    }
    let [other_bits, other_rate] = others;
    (bits_of(other_bits).is_some() && rate_of(other_rate).is_some())
        .then_some((Kind::Other("PCM of DVD-Audio with more than two channels"), bytes))
}

#[cfg(feature = "repair")]
/// `sample_rate` has to be one that [`pcm`] knows.
pub(super) fn pcm_fields(bits: u8, sample_rate: u32, channels: u8) -> [u8; PCM_BYTES - BEHIND_PLACE - 1] {
    /// All discs that were seen have it.
    const MARK: u8 = 0x10;
    let code = |is_right: &dyn Fn(u8) -> bool| (0..NO_GROUP).find(|&code| is_right(code)).unwrap_or(0);
    let bits = code(&|code| bits_of(code) == Some(bits));
    let rate = code(&|code| rate_of(code) == Some(sample_rate));
    [
        MARK,
        bits << 4 | NO_GROUP,
        rate << 4 | NO_GROUP,
        0,
        channels.saturating_sub(1),
        SAME_GAIN,
    ]
}

#[cfg(feature = "repair")]
/// What stands in front of every sound of a disc of music. `place` is where the first unit begins behind `bytes` of fields, if one does.
pub(super) fn lead(kind: u8, number: usize, bytes: usize, place: Option<usize>) -> [u8; BEHIND_PLACE + 1] {
    let place = place.map_or(0, |place| (place + bytes - BEHIND_PLACE) as u16);
    let [high, low] = place.to_be_bytes();
    let more = (bytes - LEAD_BYTES) as u8;
    [kind, number as u8 & MOST_NUMBER, 0, more, high, low]
}

#[cfg(feature = "repair")]
/// `place` is where the first unit begins in the sound of the packet, if one does.
pub(super) fn mlp_fields(number: usize, place: Option<usize>) -> Vec<u8> {
    let mut fields = lead(MLP, number, MLP_BYTES, place).to_vec();
    // Discs have a number here, whose meaning is not known.
    fields.resize(MLP_BYTES, 0);
    fields
}

/// What a packet with the number 0xa1 is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Guess {
    /// With the length of all fields.
    Mlp(usize),
    /// Has the fields of MLP, but no place where a decoder can start.
    Unsure,
    Pcm,
}

/// `body` is the whole packet behind its header.
pub(super) fn guess(body: &[u8]) -> Guess {
    /// Of MLP, where a decoder can start.
    const SYNC: [u8; 4] = [0xf8, 0x72, 0x6f, 0xbb];
    let Some(bytes) = lead_bytes(body).filter(|_| has_mlp_fields(body)) else {
        return Guess::Pcm;
    };
    if memchr::memmem::find(body.get(bytes..).unwrap_or_default(), &SYNC).is_some() {
        return Guess::Mlp(bytes);
    }
    // Silence of a film has zeros there as well.
    if body.get(6) == Some(&SAME_GAIN) {
        Guess::Pcm
    } else {
        Guess::Unsure
    }
}

pub(super) fn has_mlp_fields(body: &[u8]) -> bool {
    matches!(*body, [MLP, 0..=MOST_NUMBER, 0, 6, 0..=7, _, _, _, 0, 0, ..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_of_music_is_told_from_that_of_films() {
        let music = [
            0xa0, 1, 0, 0x0c, 1, 0xaf, 0x10, 0x2f, 0x1f, 0, 1, 0x80, 0, 0, 0, 0, 0xff, 0xff,
        ];
        let kind = |bits, sample_rate, channels| Kind::Pcm {
            bits,
            sample_rate,
            channels,
            is_of_music: true,
        };
        assert_eq!(pcm(&music), Some((kind(24, 96_000, 2), 16)));
        let mut other = music;
        (other[7], other[8], other[10]) = (0x0f, 0x8f, 0);
        assert_eq!(pcm(&other), Some((kind(16, 44_100, 1), 16)));
        (other[7], other[8], other[10]) = (0x21, 0x10, 12);
        assert!(matches!(pcm(&other), Some((Kind::Other(_), 16))));
        for silence in [0, 0xff] {
            let mut film = [silence; 40];
            film[..7].copy_from_slice(&[0xa0, 7, 0, 0x0c, 0, 1, 0x80]);
            assert_eq!(pcm(&film), None);
        }
    }

    #[test]
    fn fields_are_read_again() {
        for (bits, sample_rate, channels) in [(16, 44_100, 1), (20, 192_000, 2), (24, 88_200, 2)] {
            let lead = lead(PCM, 40, PCM_BYTES, Some(0));
            assert_eq!(lead, [0xa0, 8, 0, 8, 0, 7]);
            let fields = [&lead[..], &pcm_fields(bits, sample_rate, channels)].concat();
            let expected = Kind::Pcm {
                bits,
                sample_rate,
                channels,
                is_of_music: true,
            };
            assert_eq!(pcm(&fields), Some((expected, PCM_BYTES)));
        }
    }

    #[test]
    fn mlp_is_known_by_its_starts() {
        let start = [
            0xa1, 0, 0, 6, 0, 5, 0x49, 0xff, 0, 0, 0x20, 0x59, 0xff, 0xb0, 0xf8, 0x72, 0x6f, 0xbb,
        ];
        assert_eq!(guess(&start), Guess::Mlp(10));
        assert_eq!(guess(&start[..14]), Guess::Unsure);
        assert_eq!(guess(&[0xa1, 7, 0, 6, 0, 1, 0x80, 0, 0, 0, 0, 0]), Guess::Pcm);
        assert_eq!(guess(&[0xa1, 7, 0, 4, 0, 1, 0x80, 1, 2, 3, 4, 5]), Guess::Pcm);
    }
}
