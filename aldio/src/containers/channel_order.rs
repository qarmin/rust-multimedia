//! The layouts of channels that AIFF, CAF and QuickTime share, which know many orders besides that of WAV.

use alloc::vec::Vec;

use crate::{
    bytes::ByteReader,
    media::Endian,
    samples::{Channels, Speakers},
};

/// Kind, set of loudspeakers and number of descriptions.
const HEADER_BYTES: usize = 12;
/// What follows the label in a description of a channel: flags and coordinates.
const PLACE_BYTES: usize = 16;
/// There is no label for more loudspeakers that WAV knows.
const MOST_DESCRIPTIONS: usize = 18;
/// Enough for every layout that is understood.
pub(super) const LAYOUT_BYTES: usize = HEADER_BYTES + MOST_DESCRIPTIONS * (4 + PLACE_BYTES);

/// The channels are described one by one.
const DESCRIPTIONS: u32 = 0;
/// The set of loudspeakers has the bits of WAV.
const BITMAP: u32 = 1 << 16;

const L: u32 = 1;
const R: u32 = 2;
const C: u32 = 3;
const LFE: u32 = 4;
/// Surrounds, which stand at the sides when there are others behind them.
const LS: u32 = 5;
const RS: u32 = 6;
const LC: u32 = 7;
const RC: u32 = 8;
const CS: u32 = 9;
const SIDE_L: u32 = 10;
const SIDE_R: u32 = 11;
const TOP_L: u32 = 13;
const TOP_R: u32 = 15;
const TOP_BACK_L: u32 = 16;
const TOP_BACK_R: u32 = 18;
const REAR_L: u32 = 33;
const REAR_R: u32 = 34;
const MONO: u32 = 42;
const BACK_CENTER_DIRECT: u32 = 44;

/// Number of a layout and its channels in the order of the file. The number and that of the channels are the halves of the kind.
const LAYOUTS: [(u32, &[u32]); 38] = [
    (100, &[MONO]),
    (101, &[L, R]),
    (108, &[L, R, LS, RS]),
    (109, &[L, R, LS, RS, C]),
    (110, &[L, R, LS, RS, C, CS]),
    (111, &[L, R, REAR_L, REAR_R, C, CS, SIDE_L, SIDE_R]),
    (112, &[L, R, LS, RS, TOP_L, TOP_R, TOP_BACK_L, TOP_BACK_R]),
    (113, &[L, R, C]),
    (114, &[C, L, R]),
    (115, &[L, R, C, CS]),
    (116, &[C, L, R, CS]),
    (117, &[L, R, C, LS, RS]),
    (118, &[L, R, LS, RS, C]),
    (119, &[L, C, R, LS, RS]),
    (120, &[C, L, R, LS, RS]),
    (121, &[L, R, C, LFE, LS, RS]),
    (122, &[L, R, LS, RS, C, LFE]),
    (123, &[L, C, R, LS, RS, LFE]),
    (124, &[C, L, R, LS, RS, LFE]),
    (125, &[L, R, C, LFE, LS, RS, CS]),
    (126, &[L, R, C, LFE, LS, RS, LC, RC]),
    (127, &[C, LC, RC, L, R, LS, RS, LFE]),
    (128, &[L, R, C, LFE, LS, RS, REAR_L, REAR_R]),
    (129, &[L, R, LS, RS, C, LFE, LC, RC]),
    (131, &[L, R, CS]),
    (132, &[L, R, LS, RS]),
    (133, &[L, R, LFE]),
    (134, &[L, R, LFE, CS]),
    (135, &[L, R, LFE, LS, RS]),
    (136, &[L, R, C, LFE]),
    (137, &[L, R, C, LFE, CS]),
    (138, &[L, R, LS, RS, LFE]),
    (139, &[L, R, LS, RS, C, CS]),
    (140, &[L, R, LS, RS, C, REAR_L, REAR_R]),
    (141, &[C, L, R, LS, RS, CS]),
    (142, &[C, L, R, LS, RS, CS, LFE]),
    (143, &[C, L, R, LS, RS, REAR_L, REAR_R]),
    (144, &[C, L, R, LS, RS, REAR_L, REAR_R, CS]),
];
/// Channels and the order in which a file has them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ChannelOrder {
    channels: Channels,
    /// For every one of `channels` its place in a sample of the file; empty when the order is that of WAV.
    places: Vec<u8>,
}

impl ChannelOrder {
    /// Reads the chunks `CHAN` and `chan`; `None` when a channel has no place that WAV knows.
    pub(super) fn parse(data: &[u8]) -> Option<Self> {
        let mut reader = ByteReader::new(data, 0, Endian::Big, "the channel layout");
        let (kind, bitmap) = (reader.u32().ok()?, reader.u32().ok()?);
        match kind {
            BITMAP => {
                let channels = Channels::with_mask(bitmap.count_ones() as u16, bitmap);
                channels.speakers().map(|_| Self {
                    channels,
                    places: Vec::new(),
                })
            }
            DESCRIPTIONS => {
                let count = usize::try_from(reader.u32().ok()?).ok()?;
                if count > MOST_DESCRIPTIONS {
                    return None;
                }
                let mut labels = Vec::with_capacity(count);
                for _ in 0..count {
                    labels.push(reader.u32().ok()?);
                    reader.bytes(PLACE_BYTES).ok()?;
                }
                Self::of_labels(&labels)
            }
            _ => {
                let (_, labels) = LAYOUTS
                    .iter()
                    .find(|(number, labels)| number << 16 | labels.len() as u32 == kind)?;
                Self::of_labels(labels)
            }
        }
    }

    fn of_labels(labels: &[u32]) -> Option<Self> {
        let has_rear = labels.contains(&REAR_L) || labels.contains(&REAR_R);
        let mut speakers = Speakers::default();
        let mut places = Vec::with_capacity(labels.len());
        for (place, &label) in (0_u8..).zip(labels) {
            let speaker = speaker_of(label, has_rear)?;
            if speakers.contains(speaker) {
                return None;
            }
            speakers = speakers.with(speaker);
            places.push((speaker.mask(), place));
        }
        if places.is_empty() {
            return None;
        }
        let is_sorted = places.is_sorted();
        places.sort_unstable();
        Some(Self {
            channels: Channels::at_speakers(speakers),
            places: if is_sorted {
                Vec::new()
            } else {
                places.into_iter().map(|(_, place)| place).collect()
            },
        })
    }

    /// Tells a track its channels when their number fits. Only the decoder of PCM changes their order, all others get none that is not that of WAV.
    pub(super) fn describe(self, is_pcm: bool, channels: &mut Channels, codec_config: &mut Vec<u8>) {
        if self.channels.count() == channels.count() && (is_pcm || self.places.is_empty()) {
            *channels = self.channels;
            if is_pcm {
                *codec_config = self.places;
            }
        }
    }
}

const fn speaker_of(label: u32, has_rear: bool) -> Option<Speakers> {
    const TOP_CENTER_BIT: u32 = 11;
    Some(match label {
        L => Speakers::FRONT_LEFT,
        R => Speakers::FRONT_RIGHT,
        C | MONO => Speakers::FRONT_CENTER,
        LFE => Speakers::LOW_FREQUENCY,
        LS if has_rear => Speakers::SIDE_LEFT,
        RS if has_rear => Speakers::SIDE_RIGHT,
        LS | REAR_L => Speakers::BACK_LEFT,
        RS | REAR_R => Speakers::BACK_RIGHT,
        LC => Speakers::FRONT_LEFT_OF_CENTER,
        RC => Speakers::FRONT_RIGHT_OF_CENTER,
        CS | BACK_CENTER_DIRECT => Speakers::BACK_CENTER,
        SIDE_L => Speakers::SIDE_LEFT,
        SIDE_R => Speakers::SIDE_RIGHT,
        // The seven at the ceiling follow each other as in WAV.
        12..=TOP_BACK_R => Speakers::from_mask(1 << (TOP_CENTER_BIT + label - 12)),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(number: u8, count: u8) -> Option<ChannelOrder> {
        ChannelOrder::parse(&[0, number, 0, count, 0, 0, 0, 0, 0, 0, 0, 0])
    }

    fn order(mask: u32, places: &[u8]) -> ChannelOrder {
        ChannelOrder {
            channels: Channels::with_mask(mask.count_ones() as u16, mask),
            places: places.to_vec(),
        }
    }

    fn described(labels: &[u32]) -> Option<ChannelOrder> {
        let mut data = [DESCRIPTIONS, 0, labels.len() as u32].map(u32::to_be_bytes).concat();
        for label in labels {
            data.extend(label.to_be_bytes());
            data.extend([0; PLACE_BYTES]);
        }
        ChannelOrder::parse(&data)
    }

    #[test]
    fn layouts_in_the_order_of_wav() {
        assert_eq!(layout(121, 6), Some(order(0x3f, &[])));
        assert_eq!(layout(100, 1), Some(order(0x4, &[])));
        assert_eq!(layout(101, 2), Some(order(0x3, &[])));
        assert_eq!(
            ChannelOrder::parse(&[0, 1, 0, 0, 0, 0, 0, 0x33]),
            Some(order(0x33, &[]))
        );
    }

    #[test]
    fn layouts_in_other_orders() {
        assert_eq!(layout(114, 3), Some(order(0x7, &[1, 2, 0])));
        assert_eq!(layout(122, 6), Some(order(0x3f, &[0, 1, 4, 5, 2, 3])));
        assert_eq!(layout(124, 6), Some(order(0x3f, &[1, 2, 0, 5, 3, 4])));
        assert_eq!(layout(128, 8), Some(order(0x63f, &[0, 1, 2, 3, 6, 7, 4, 5])));
        assert_eq!(layout(144, 8), Some(order(0x737, &[1, 2, 0, 5, 6, 7, 3, 4])));
    }

    #[test]
    fn channels_described_one_by_one() {
        assert_eq!(described(&[L, R]), Some(order(0x3, &[])));
        assert_eq!(described(&[R, L]), Some(order(0x3, &[1, 0])));
        assert_eq!(described(&[C, L, R, 14]), Some(order(0x2007, &[1, 2, 0, 3])));
        assert_eq!(described(&[L, R, 200]), None);
        assert_eq!(described(&[L, L]), None);
        assert_eq!(described(&[]), None);
        assert_eq!(described(&[L; 19]), None);
    }

    #[test]
    fn unknown_and_short_layouts() {
        assert_eq!(layout(124, 5), None);
        assert_eq!(layout(147, 0), None);
        assert_eq!(ChannelOrder::parse(&[0, 1]), None);
        assert_eq!(
            ChannelOrder::parse(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 1]),
            None
        );
    }

    #[test]
    fn numbers_of_layouts_are_there_once() {
        let mut numbers: Vec<_> = LAYOUTS.iter().map(|(number, _)| number).collect();
        numbers.dedup();
        assert_eq!(numbers.len(), LAYOUTS.len());
        for (_, labels) in &LAYOUTS {
            assert!(ChannelOrder::of_labels(labels).is_some(), "{labels:?}");
        }
    }

    #[test]
    fn only_pcm_gets_another_order() {
        for (is_pcm, number, expected, places) in [
            (true, 124, Channels::with_mask(6, 0x3f), &[1, 2, 0, 5, 3, 4][..]),
            (false, 124, Channels::new(6), &[][..]),
            (false, 121, Channels::with_mask(6, 0x3f), &[][..]),
            (true, 121, Channels::with_mask(6, 0x3f), &[][..]),
        ] {
            let (mut channels, mut config) = (Channels::new(6), Vec::new());
            layout(number, 6).unwrap().describe(is_pcm, &mut channels, &mut config);
            assert_eq!((channels, config.as_slice()), (expected, places), "{number}");
        }
        let (mut channels, mut config) = (Channels::STEREO, Vec::new());
        layout(124, 6).unwrap().describe(true, &mut channels, &mut config);
        assert_eq!((channels, config.len()), (Channels::STEREO, 0));
    }
}
