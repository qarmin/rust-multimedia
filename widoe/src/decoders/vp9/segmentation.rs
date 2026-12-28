//! Parameters that differ between the segments of a frame, VP9 bitstream specification, section 6.2.11.

use super::{block::Reference, header::Quantization};
use crate::decoders::common::{bit_reader::BitReader, bool_decoder::BoolDecoder};

pub(super) const SEGMENTS: usize = 8;
const CERTAIN: u8 = 255;
/// Bits of the value and whether a sign follows, for the quantizer, the filter level, the reference and the skip flag.
const FEATURES: [(u32, bool); 4] = [(8, true), (6, true), (2, false), (0, false)];

#[derive(Clone, Copy, Debug, Default)]
struct Features {
    quantizer: Option<i32>,
    filter_level: Option<i32>,
    reference: Option<Reference>,
    skips: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct MapUpdate {
    pub(super) tree: [u8; 7],
    /// Set when the segments are coded relative to those of the frame before.
    pub(super) prediction: Option<[u8; 3]>,
}

impl MapUpdate {
    pub(super) fn read_segment(&self, bits: &mut BoolDecoder<'_>) -> u8 {
        let high = usize::from(bits.bool(self.tree[0]));
        let middle = usize::from(bits.bool(self.tree[1 + high]));
        let low = usize::from(bits.bool(self.tree[3 + 2 * high + middle]));
        (4 * high + 2 * middle + low) as u8
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct Segmentation {
    pub(super) is_enabled: bool,
    pub(super) map_update: Option<MapUpdate>,
    /// Values replace those of the frame instead of being added.
    pub(super) is_absolute: bool,
    features: [Features; SEGMENTS],
}

fn read_probability(bits: &mut BitReader<'_>) -> u8 {
    if bits.flag() { bits.read(8) as u8 } else { CERTAIN }
}

impl Segmentation {
    pub(super) fn read(&mut self, bits: &mut BitReader<'_>) {
        self.is_enabled = bits.flag();
        self.map_update = None;
        if !self.is_enabled {
            return;
        }
        if bits.flag() {
            let tree = std::array::from_fn(|_| read_probability(bits));
            let prediction = bits.flag().then(|| std::array::from_fn(|_| read_probability(bits)));
            self.map_update = Some(MapUpdate { tree, prediction });
        }
        if bits.flag() {
            self.is_absolute = bits.flag();
            for features in &mut self.features {
                let [quantizer, filter_level, reference, skips] = FEATURES.map(|(count, is_signed)| {
                    bits.flag().then(|| {
                        let value = bits.read(count) as i32;
                        if is_signed && bits.flag() { -value } else { value }
                    })
                });
                *features = Features {
                    quantizer,
                    filter_level,
                    reference: reference.map(|value| Reference::ALL[value as usize]),
                    skips: skips.is_some(),
                };
            }
        }
    }

    /// Quantizer, filter level, reference and skip flag of a segment as they are coded.
    pub(super) fn coded_features(&self, segment: u8) -> [Option<i16>; 4] {
        let Features {
            quantizer,
            filter_level,
            reference,
            skips,
        } = self.features(segment);
        [
            quantizer.map(|value| value as i16),
            filter_level.map(|value| value as i16),
            reference.map(|reference| i16::from(reference as u8)),
            skips.then_some(0),
        ]
    }

    fn features(&self, segment: u8) -> Features {
        if self.is_enabled {
            self.features[usize::from(segment)]
        } else {
            Features::default()
        }
    }

    fn adjust(&self, value: u8, feature: Option<i32>) -> i32 {
        match feature {
            None => i32::from(value),
            Some(replacement) if self.is_absolute => replacement,
            Some(offset) => i32::from(value) + offset,
        }
    }

    pub(super) fn quantizer_index(&self, segment: u8, quantization: &Quantization) -> i32 {
        let feature = self.features(segment).quantizer;
        self.adjust(quantization.base, feature).clamp(0, i32::from(u8::MAX))
    }

    pub(super) fn filter_level(&self, segment: u8, level: u8) -> i32 {
        self.adjust(level, self.features(segment).filter_level)
            .clamp(0, super::filter::MAX_LEVEL)
    }

    /// The only reference of the blocks of this segment.
    pub(super) fn reference(&self, segment: u8) -> Option<Reference> {
        self.features(segment).reference
    }

    pub(super) fn skips(&self, segment: u8) -> bool {
        self.features(segment).skips
    }
}
