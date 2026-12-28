//! The description of a stream: RFC 7845, section 5.1.

use alloc::vec::Vec;

use super::Fault;
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::samples::Channels;

/// `OpusHead` as in Ogg and Matroska.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Head {
    pub(crate) channels: u8,
    /// Samples at 48 kHz that are not to be played.
    pub(crate) skip: u16,
    /// In 1/256 dB.
    gain: i16,
    has_speakers: bool,
    pub(crate) streams: usize,
    /// How many of the first streams have two channels.
    pub(super) pairs: usize,
    pub(super) mapping: Mapping,
}

/// How the channels are made of the decoded ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Mapping {
    /// For each channel, which decoded one it is.
    Places(Vec<u8>),
    /// Ambisonics of RFC 8486: for each decoded channel, how much of it every channel gets, in 1/32768.
    Matrix(Vec<i16>),
    /// RFC 8486 forbids to guess what families without a description mean.
    Unknown,
}

/// A channel without sound.
pub(super) const SILENT: u8 = u8::MAX;
const MAGIC: &[u8] = b"OpusHead";
/// Families of mappings: RFC 7845, section 5.1.1, and RFC 8486, section 3.
const SPEAKERS: u8 = 1;
const AMBISONICS: u8 = 2;
const AMBISONICS_WITH_MATRIX: u8 = 3;
const NO_MEANING: u8 = u8::MAX;
/// Without the table of channels.
const BYTES: usize = 19;

/// Writes how many samples at the start are not to be played into a header. `None` when it is none.
#[cfg(feature = "cut")]
pub(crate) fn set_skip(head: &mut [u8], samples: u16) -> Option<()> {
    const PLACE: usize = 10;
    let field = head
        .strip_prefix(MAGIC)
        .is_some()
        .then_some(PLACE..PLACE + size_of::<u16>())?;
    head.get_mut(field)?.copy_from_slice(&samples.to_le_bytes());
    Some(())
}

impl Head {
    #[cfg(feature = "repair")]
    pub(crate) const GUESSED_CHANNELS: u16 = 2;

    pub(crate) fn parse(data: &[u8]) -> Result<Self, Fault> {
        const TOO_SHORT: Fault = "the header of Opus is too short";
        const WRONG_CHANNELS: Fault = "the header of Opus names channels that do not exist";
        const MAX_VERSION: u8 = 15;
        const MAX_PLACED_CHANNELS: u8 = 8;
        let (fixed, table) = data.split_first_chunk::<BYTES>().ok_or(TOO_SHORT)?;
        let [
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            version,
            channels,
            s0,
            s1,
            _,
            _,
            _,
            _,
            g0,
            g1,
            family,
        ] = *fixed;
        if !fixed.starts_with(MAGIC) || version > MAX_VERSION || channels == 0 {
            return Err("the header of Opus is broken");
        }
        let mut head = Self {
            channels,
            skip: u16::from_le_bytes([s0, s1]),
            gain: i16::from_le_bytes([g0, g1]),
            has_speakers: family == 0 || family == SPEAKERS && channels <= MAX_PLACED_CHANNELS,
            streams: 1,
            pairs: usize::from(channels == 2),
            mapping: Mapping::Places((0..channels).collect()),
        };
        if family == 0 {
            // More channels need another family.
            return if channels <= 2 { Ok(head) } else { Err(WRONG_CHANNELS) };
        }
        if !matches!(family, SPEAKERS | AMBISONICS | AMBISONICS_WITH_MATRIX | NO_MEANING) {
            head.mapping = Mapping::Unknown;
            return Ok(head);
        }
        let [streams, pairs, table @ ..] = table else {
            return Err(TOO_SHORT);
        };
        (head.streams, head.pairs) = (usize::from(*streams), usize::from(*pairs));
        let decoded = head.streams + head.pairs;
        if head.pairs > head.streams || head.streams == 0 || decoded > usize::from(SILENT) {
            return Err(WRONG_CHANNELS);
        }
        let channels = usize::from(channels);
        head.mapping = if family == AMBISONICS_WITH_MATRIX {
            let (factors, _) = table.as_chunks::<2>();
            let factors = factors.get(..channels * decoded).ok_or(TOO_SHORT)?;
            Mapping::Matrix(factors.iter().map(|&factor| i16::from_le_bytes(factor)).collect())
        } else {
            let places = table.get(..channels).ok_or(TOO_SHORT)?;
            if places
                .iter()
                .any(|&place| place != SILENT && usize::from(place) >= decoded)
            {
                return Err(WRONG_CHANNELS);
            }
            Mapping::Places(places.to_vec())
        };
        Ok(head)
    }

    /// The bytes of a header for a stream that has lost its own. Always with two channels: packets with one are played on both, while a decoder told of one would mix the others down, and a packet of either kind may come later.
    #[cfg(feature = "repair")]
    pub(crate) fn guessed() -> Vec<u8> {
        [
            &b"OpusHead\x01"[..],
            &[Self::GUESSED_CHANNELS as u8],
            &[0; 2],
            &super::SAMPLE_RATE.to_le_bytes(),
            &[0; 3],
        ]
        .concat()
    }

    /// For a stream without a header.
    pub(super) fn plain(channels: u8) -> Option<Self> {
        matches!(channels, 1 | 2).then(|| Self {
            channels,
            skip: 0,
            gain: 0,
            has_speakers: true,
            streams: 1,
            pairs: usize::from(channels == 2),
            mapping: Mapping::Places((0..channels).collect()),
        })
    }

    pub(crate) fn layout(&self) -> Channels {
        if self.has_speakers {
            Channels::in_vorbis_order(self.channels)
        } else {
            Channels::new(u16::from(self.channels))
        }
    }

    /// For each channel of [`Self::layout`], its place in the stream.
    pub(super) fn order(&self) -> Vec<usize> {
        let count = usize::from(self.channels);
        let order = if self.has_speakers {
            Channels::vorbis_order(count)
        } else {
            &[]
        };
        (0..count)
            .map(|place| order.get(place).copied().unwrap_or(place))
            .collect()
    }

    /// Factor for every sample.
    pub(super) fn factor(&self) -> f32 {
        10_f32.powf(f32::from(self.gain) / (20.0 * 256.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(channels: u8, gain: i16, family: u8, table: &[u8]) -> Vec<u8> {
        let [low, high] = gain.to_le_bytes();
        let fixed = [&b"OpusHead"[..], &[1, channels, 0x38, 1, 0, 0, 0, 0, low, high, family]].concat();
        [&fixed, table].concat()
    }

    #[test]
    fn the_header_places_the_channels() {
        let plain = Head::parse(&head(2, 0, 0, &[])).unwrap();
        assert_eq!((plain.skip, plain.streams, plain.pairs), (312, 1, 1));
        assert_eq!(plain.order(), [0, 1]);
        let surround = Head::parse(&head(6, 0, 1, &[4, 2, 0, 4, 1, 2, 3, 5])).unwrap();
        assert_eq!((surround.streams, surround.pairs), (4, 2));
        // Left, right, center, low frequencies and the back ones, each with its place in the order of Vorbis.
        assert_eq!(surround.order(), [0, 2, 1, 5, 3, 4]);
        assert_eq!(surround.mapping, Mapping::Places(vec![0, 4, 1, 2, 3, 5]));
    }

    #[test]
    fn ambisonics_may_have_a_matrix() {
        let matrix = [1_i16, -2, 3, -4, 5, -6, 7, -8, 9, -10, 11, -12];
        let table = [&[2, 1][..], &matrix.map(i16::to_le_bytes).concat()].concat();
        let ambisonics = Head::parse(&head(4, 0, 3, &table)).unwrap();
        assert_eq!((ambisonics.streams, ambisonics.pairs), (2, 1));
        assert_eq!(ambisonics.mapping, Mapping::Matrix(matrix.to_vec()));
        assert_eq!(ambisonics.layout(), Channels::new(4));
        Head::parse(&head(4, 0, 3, &table[..25])).unwrap_err();
        let placed = Head::parse(&head(4, 0, 2, &[4, 0, 0, 1, 2, 3])).unwrap();
        assert_eq!(placed.mapping, Mapping::Places(vec![0, 1, 2, 3]));
    }

    #[test]
    fn families_without_a_description_are_not_guessed() {
        let unknown = Head::parse(&head(4, 0, 9, &[])).unwrap();
        assert_eq!(unknown.mapping, Mapping::Unknown);
    }

    #[test]
    fn the_gain_is_in_parts_of_a_decibel() {
        let louder = Head::parse(&head(1, 6 * 256, 0, &[])).unwrap();
        assert!((louder.factor() - 1.995).abs() < 0.001);
    }

    #[test]
    fn senseless_headers_are_refused() {
        for data in [
            head(0, 0, 0, &[]),
            head(3, 0, 0, &[]),
            head(2, 0, 1, &[1, 1, 0]),
            head(2, 0, 1, &[1, 2, 0, 1]),
            head(2, 0, 1, &[1, 1, 0, 2]),
            head(2, 0, 1, &[0, 0, 255, 255]),
            head(1, 0, 0, &[])[..18].to_vec(),
        ] {
            Head::parse(&data).unwrap_err();
        }
    }
}
