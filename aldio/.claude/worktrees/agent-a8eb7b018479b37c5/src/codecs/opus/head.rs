//! The description of a stream: RFC 7845, section 5.1.

use super::Fault;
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
    /// For each channel, which decoded one it is.
    pub(super) mapping: Vec<u8>,
}

/// A channel without sound.
pub(super) const SILENT: u8 = u8::MAX;
const MAGIC: &[u8] = b"OpusHead";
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
            has_speakers: family == 0 || family == 1 && channels <= MAX_PLACED_CHANNELS,
            streams: 1,
            pairs: usize::from(channels == 2),
            mapping: (0..channels).collect(),
        };
        if family != 0 {
            let [streams, pairs, mapping @ ..] = table else {
                return Err(TOO_SHORT);
            };
            (head.streams, head.pairs) = (usize::from(*streams), usize::from(*pairs));
            head.mapping = mapping.get(..usize::from(channels)).ok_or(TOO_SHORT)?.to_vec();
        }
        let decoded = head.streams + head.pairs;
        let is_known = |&place: &u8| place == SILENT || usize::from(place) < decoded;
        if head.pairs > head.streams
            || head.streams == 0
            || decoded > usize::from(SILENT)
            || !head.mapping.iter().all(is_known)
        {
            return Err("the header of Opus names channels that do not exist");
        }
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
            mapping: (0..channels).collect(),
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
        assert_eq!(surround.mapping, [0, 4, 1, 2, 3, 5]);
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
