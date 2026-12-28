//! What the sequence header of AV1 tells about the pictures: section 5.5 of its specification.

use super::av1::Unit;
use crate::decoders::common::bit_reader::BitReader;

const SEQUENCE_HEADER: u8 = 1;
const TEMPORAL_DELIMITER: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Av1Sequence {
    profile: u8,
    level: u8,
    is_high_tier: bool,
    is_high_depth: bool,
    is_twelve_bit: bool,
    is_monochrome: bool,
    /// Whether chroma has half of the samples across and down.
    subsampling: (bool, bool),
    chroma_place: u8,
    /// Pictures in a time and that time in seconds, when all are shown equally long.
    pub(crate) rate: Option<(u32, u32)>,
}

/// The units in the data with their payloads, up to the first broken one.
fn units(data: &[u8]) -> impl Iterator<Item = (Unit, &[u8], &[u8])> {
    let mut rest = data;
    std::iter::from_fn(move || {
        let unit = Unit::first(rest)?;
        let (whole, behind) = rest.split_at_checked(unit.end)?;
        rest = behind;
        Some((unit, whole, whole.get(unit.payload..)?))
    })
}

/// `uvlc()`
fn variable_length(bits: &mut BitReader<'_>) -> u32 {
    const MOST_ZEROS: usize = 32;
    let zeros = (0..MOST_ZEROS).take_while(|_| !bits.flag()).count();
    if zeros >= MOST_ZEROS {
        return u32::MAX;
    }
    let base = (1_u32 << zeros) - 1;
    base.saturating_add(long(bits, zeros as u32))
}

fn long(bits: &mut BitReader<'_>, count: u32) -> u32 {
    const HALF: u32 = 16;
    let high = count.saturating_sub(HALF);
    let upper = bits.read(high);
    upper << count.min(HALF) | bits.read(count.min(HALF))
}

impl Av1Sequence {
    /// From the first sequence header in a packet.
    pub(crate) fn of_packet(data: &[u8]) -> Option<Self> {
        units(data)
            .find(|(unit, ..)| unit.kind == SEQUENCE_HEADER)
            .and_then(|(.., payload)| Self::read(payload))
    }

    fn read(payload: &[u8]) -> Option<Self> {
        const LEVEL_WITH_TIER: u8 = 7;
        let bits = &mut BitReader::new(payload);
        let profile = bits.read(3) as u8;
        let _is_still = bits.flag();
        let is_reduced = bits.flag();
        let mut rate = None;
        let (mut level, mut is_high_tier) = (0, false);
        if is_reduced {
            level = bits.read(5) as u8;
        } else {
            let (told, delay_bits) = read_timing(bits);
            rate = told;
            let has_display_delay = bits.flag();
            for point in 0..=bits.read(5) {
                let _layers = bits.read(12);
                let its_level = bits.read(5) as u8;
                let its_tier = its_level > LEVEL_WITH_TIER && bits.flag();
                if point == 0 {
                    (level, is_high_tier) = (its_level, its_tier);
                }
                if let Some(delay_bits) = delay_bits
                    && bits.flag()
                {
                    bits.skip(2 * delay_bits + 1);
                }
                if has_display_delay && bits.flag() {
                    bits.skip(4);
                }
            }
        }
        skip_size_and_tools(bits, is_reduced);
        let mut sequence = Self {
            profile,
            level,
            is_high_tier,
            is_high_depth: false,
            is_twelve_bit: false,
            is_monochrome: false,
            subsampling: (true, true),
            chroma_place: 0,
            rate,
        };
        sequence.read_colors(bits);
        (!bits.is_overread()).then_some(sequence)
    }

    /// `color_config()`
    fn read_colors(&mut self, bits: &mut BitReader<'_>) {
        const MAIN: u8 = 0;
        const HIGH: u8 = 1;
        const PROFESSIONAL: u8 = 2;
        /// Primaries, transfer and matrix of sRGB, which has no other format.
        const RGB: [u32; 3] = [1, 13, 0];
        const UNKNOWN: u32 = 2;
        self.is_high_depth = bits.flag();
        self.is_twelve_bit = self.profile == PROFESSIONAL && self.is_high_depth && bits.flag();
        self.is_monochrome = self.profile != HIGH && bits.flag();
        let codes = if bits.flag() {
            [0; 3].map(|_| bits.read(8))
        } else {
            [UNKNOWN; 3]
        };
        if self.is_monochrome {
            return;
        }
        if codes == RGB {
            self.subsampling = (false, false);
            return;
        }
        let _is_full_range = bits.flag();
        self.subsampling = match self.profile {
            MAIN => (true, true),
            HIGH => (false, false),
            _ if self.is_twelve_bit => {
                let across = bits.flag();
                (across, across && bits.flag())
            }
            _ => (true, false),
        };
        if self.subsampling == (true, true) {
            self.chroma_place = bits.read(2) as u8;
        }
    }

    /// `av1C` of the binding of AV1 to MP4, section 2.3, without the units behind it.
    fn record_head(&self) -> [u8; 4] {
        const MARKER_AND_VERSION: u8 = 0x81;
        let flags = [
            self.is_high_tier,
            self.is_high_depth,
            self.is_twelve_bit,
            self.is_monochrome,
            self.subsampling.0,
            self.subsampling.1,
        ];
        let flags = flags.into_iter().fold(0, |byte, flag| byte << 1 | u8::from(flag));
        [
            MARKER_AND_VERSION,
            self.profile << 5 | self.level,
            flags << 2 | self.chroma_place,
            0,
        ]
    }
}

/// `timing_info()` and `decoder_model_info()`: the rate and the length of the delays that operating points tell.
fn read_timing(bits: &mut BitReader<'_>) -> (Option<(u32, u32)>, Option<u32>) {
    const LONG: u32 = 32;
    if !bits.flag() {
        return (None, None);
    }
    let (units, scale) = (long(bits, LONG), long(bits, LONG));
    let is_equal = bits.flag();
    let rate = is_equal
        .then(|| variable_length(bits).checked_add(1)?.checked_mul(units))
        .flatten()
        .filter(|&ticks| ticks > 0)
        .map(|ticks| (scale, ticks));
    if !bits.flag() {
        return (rate, None);
    }
    let delay_bits = bits.read(5) + 1;
    bits.skip(LONG + 5 + 5);
    (rate, Some(delay_bits))
}

fn skip_size_and_tools(bits: &mut BitReader<'_>, is_reduced: bool) {
    let sides = [bits.read(4) + 1, bits.read(4) + 1];
    bits.skip(sides[0] + sides[1]);
    if !is_reduced && bits.flag() {
        bits.skip(4 + 3);
    }
    // superblocks of 128 samples, filter intra, filter of intra edges
    bits.skip(3);
    if !is_reduced {
        // compound of inter and intra, masks, warped motion, two filters
        bits.skip(4);
        let has_order = bits.flag();
        if has_order {
            bits.skip(2);
        }
        let may_use_screen_tools = bits.flag() || bits.flag();
        if may_use_screen_tools && !bits.flag() {
            bits.skip(1);
        }
        if has_order {
            bits.skip(3);
        }
    }
    // larger pictures than coded, two filters
    bits.skip(3);
}

/// `av1C` for a stream that has none, from a packet with a sequence header.
pub(crate) fn record(data: &[u8]) -> Option<Vec<u8>> {
    let (unit, whole, payload) = units(data).find(|(unit, ..)| unit.kind == SEQUENCE_HEADER)?;
    let head = Av1Sequence::read(payload).filter(|_| unit.has_size)?.record_head();
    Some([&head[..], whole].concat())
}

/// Without the delimiter in front, which containers leave out.
pub(crate) fn without_delimiter(data: &[u8]) -> &[u8] {
    Unit::first(data)
        .filter(|unit| unit.kind == TEMPORAL_DELIMITER)
        .and_then(|unit| data.get(unit.end..))
        .unwrap_or(data)
}

#[cfg(all(test, feature = "containers"))]
mod tests {
    use std::fs;

    use super::*;
    use crate::{
        containers,
        limits::{Cancel, Limits},
        media::VideoCodec,
    };

    /// Encoders write the sequence header into the record, too.
    #[test]
    fn records_of_the_samples_are_made_again() {
        let mut found = 0;
        for file in fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus/av1")).unwrap() {
            let path = file.unwrap().path();
            let data = fs::read(&path).unwrap();
            let Ok(demuxer) = containers::open(&data, Limits::default(), &Cancel::default()) else {
                continue;
            };
            let track = demuxer.info().tracks.iter().find(|track| track.video().is_some());
            let Some(track) = track.filter(|track| track.codec_config.len() > 4) else {
                continue;
            };
            assert_eq!(track.video().unwrap().codec, VideoCodec::Av1);
            let record = record(&track.codec_config[4..]).unwrap();
            // some programs tell the delay of the first picture or a level of their own
            assert_eq!(record[..3], track.codec_config[..3], "{}", path.display());
            found += 1;
        }
        assert!(found > 8, "{found}");
    }

    #[test]
    fn long_numbers() {
        // 001 01 is 4, 1 is 0
        let bits = &mut BitReader::new(&[0b0010_1100, 0xFF, 0xFF, 0xFF, 0xFF]);
        assert_eq!((variable_length(bits), variable_length(bits)), (4, 0));
        bits.skip(2);
        assert_eq!(long(bits, 32), u32::MAX);
        assert_eq!(variable_length(&mut BitReader::new(&[0; 8])), u32::MAX);
    }
}
