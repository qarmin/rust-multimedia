//! Frame header of RFC 6386, section 9, and the state that lasts from one frame to the next.

use super::{
    bits::{BoolDecoder, Decisions, HeaderBits},
    tables::{
        AC_QUANT, COEFF_PROBS, COEFF_UPDATE_PROBS, DC_QUANT, DEFAULT_UV_MODE_PROBS, DEFAULT_VECTOR_PROBS,
        DEFAULT_YMODE_PROBS, TokenProbs, VECTOR_PROB_COUNT, VECTOR_UPDATE_PROBS,
    },
};
use crate::decoders::common::bool_encoder::BoolEncoder;

pub(super) const SEGMENTS: usize = 4;
pub(super) const TAG_SIZE: usize = 3;
const KEY_HEADER_SIZE: usize = 7;
const START_CODE: &[u8] = &[0x9D, 0x01, 0x2A];
const DIMENSION_MASK: u16 = 0x3FFF;
const MAX_VERSION: u8 = 3;

/// The uncompressed beginning of a frame.
#[derive(Debug, Clone, Copy)]
pub(super) struct FrameTag {
    pub(super) is_key: bool,
    pub(super) version: u8,
    pub(super) is_shown: bool,
    pub(super) first_partition: usize,
    /// Only key frames have one.
    pub(super) size: Option<(u32, u32)>,
}

impl FrameTag {
    /// Writes the tag for a first partition of this length. `None` when it is too long.
    pub(super) fn to_bytes(self, first_partition: usize) -> Option<Vec<u8>> {
        const LENGTH_BITS: u32 = 19;
        let length = u32::try_from(first_partition)
            .ok()
            .filter(|length| length >> LENGTH_BITS == 0)?;
        let bits = u32::from(!self.is_key) | u32::from(self.version) << 1 | u32::from(self.is_shown) << 4 | length << 5;
        let mut data = bits.to_le_bytes()[..TAG_SIZE].to_vec();
        if let Some(size) = self.size {
            data.extend(START_CODE);
            for length in <[u32; 2]>::from(size) {
                data.extend(u16::try_from(length).ok()?.to_le_bytes());
            }
        }
        Some(data)
    }

    /// Returns the tag and what follows it, or the name of what is broken.
    pub(super) fn parse(data: &[u8]) -> Result<(Self, &[u8]), &'static str> {
        let (&tag, rest) = data.split_first_chunk::<TAG_SIZE>().ok_or("VP8 frame tag")?;
        let [low, middle, high] = tag;
        let bits = u32::from_le_bytes([low, middle, high, 0]);
        let mut tag = Self {
            is_key: bits & 1 == 0,
            version: (bits >> 1 & 7) as u8,
            is_shown: bits >> 4 & 1 != 0,
            first_partition: (bits >> 5) as usize,
            size: None,
        };
        if tag.version > MAX_VERSION {
            return Err("VP8 version");
        }
        if !tag.is_key {
            return Ok((tag, rest));
        }
        let (header, rest) = rest
            .split_first_chunk::<KEY_HEADER_SIZE>()
            .ok_or("VP8 key frame header")?;
        let [start @ .., w0, w1, h0, h1] = header;
        if start != START_CODE {
            return Err("VP8 start code");
        }
        let dimension = |low, high| u32::from(u16::from_le_bytes([low, high]) & DIMENSION_MASK);
        let size = (dimension(*w0, *w1), dimension(*h0, *h1));
        if size.0 == 0 || size.1 == 0 {
            return Err("VP8 frame size");
        }
        tag.size = Some(size);
        Ok((tag, rest))
    }
}

/// Probabilities that a frame may keep to itself (`refresh_entropy_probs`).
#[derive(Clone)]
pub(super) struct Entropy {
    pub(super) tokens: Box<TokenProbs>,
    pub(super) vectors: [[u8; VECTOR_PROB_COUNT]; 2],
    pub(super) luma_modes: [u8; 4],
    pub(super) chroma_modes: [u8; 3],
}

impl Default for Entropy {
    fn default() -> Self {
        Self {
            tokens: Box::new(COEFF_PROBS),
            vectors: DEFAULT_VECTOR_PROBS,
            luma_modes: DEFAULT_YMODE_PROBS,
            chroma_modes: DEFAULT_UV_MODE_PROBS,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Segmentation {
    pub(super) enabled: bool,
    pub(super) update_map: bool,
    absolute: bool,
    quantizers: [i32; SEGMENTS],
    filter_levels: [i32; SEGMENTS],
    pub(super) tree: [u8; 3],
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct FilterHeader {
    pub(super) simple: bool,
    level: i32,
    pub(super) sharpness: u8,
    pub(super) deltas_enabled: bool,
    reference_deltas: [i32; 4],
    mode_deltas: [i32; 4],
}

/// Factors for DC and AC coefficients.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Quantizers {
    pub(super) luma: [i32; 2],
    pub(super) luma_dc: [i32; 2],
    pub(super) chroma: [i32; 2],
}

/// Where a reference picture is copied from before the new picture replaces the ones it refreshes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Refresh {
    Keep,
    FromLast,
    /// From the alternate picture for the golden one and the other way round.
    FromOther,
    Current,
}

impl Refresh {
    fn read(refresh: bool, bits: &mut impl Decisions) -> Self {
        match if refresh { None } else { Some(bits.literal(2)) } {
            None => Self::Current,
            Some(1) => Self::FromLast,
            Some(2) => Self::FromOther,
            Some(_) => Self::Keep,
        }
    }
}

/// What changes how macroblocks of this frame are read.
pub(super) struct FrameHeader {
    pub(super) partitions: usize,
    pub(super) quantizers: [Quantizers; SEGMENTS],
    pub(super) golden: Refresh,
    pub(super) alternate: Refresh,
    pub(super) refresh_last: bool,
    /// Nothing of the frame reaches those behind it, neither its picture nor anything of its header.
    pub(super) is_isolated: bool,
    pub(super) skip_probability: Option<u8>,
    pub(super) inter_probability: u8,
    pub(super) last_probability: u8,
    pub(super) golden_probability: u8,
}

/// State kept between frames.
#[derive(Clone, Default)]
pub(super) struct Context {
    pub(super) entropy: Entropy,
    /// Replaces `entropy` after a frame that keeps its probabilities to itself.
    saved_entropy: Option<Entropy>,
    pub(super) segmentation: Segmentation,
    pub(super) filter: FilterHeader,
    /// Whether vectors into the golden and the alternate picture have their sign flipped.
    pub(super) sign_bias: [bool; 2],
}

/// Whether a frame can be left out without any effect on others.
pub(super) fn is_isolated(data: &[u8]) -> bool {
    let Ok((tag, rest)) = FrameTag::parse(data) else {
        return false;
    };
    let first = rest.get(..tag.first_partition);
    first.is_some_and(|first| {
        Context::default()
            .read_header(&mut BoolDecoder::new(first), tag.is_key)
            .is_isolated
    })
}

impl Context {
    pub(super) fn read_header(&mut self, bits: &mut impl Decisions, is_key: bool) -> FrameHeader {
        if is_key {
            *self = Self::default();
            // colour space and whether samples need clamping, which changes nothing in valid streams
            bits.literal(2);
        }
        let has_new_segments = self.read_segmentation(bits);
        let has_new_filter = self.read_filter(bits);
        let partitions = 1 << bits.literal(2);
        let quantizers = self.read_quantizers(bits);
        let mut header = FrameHeader {
            partitions,
            quantizers,
            golden: Refresh::Current,
            alternate: Refresh::Current,
            refresh_last: true,
            is_isolated: false,
            skip_probability: None,
            inter_probability: 0,
            last_probability: 0,
            golden_probability: 0,
        };
        let refresh_entropy = if is_key {
            bits.flag()
        } else {
            let (golden, alternate) = (bits.flag(), bits.flag());
            header.golden = Refresh::read(golden, bits);
            header.alternate = Refresh::read(alternate, bits);
            self.sign_bias = [bits.flag(), bits.flag()];
            let refresh_entropy = bits.flag();
            header.refresh_last = bits.flag();
            let is_kept = header.refresh_last || refresh_entropy || has_new_segments || has_new_filter;
            header.is_isolated = !is_kept && [header.golden, header.alternate] == [Refresh::Keep; 2];
            refresh_entropy
        };
        self.saved_entropy = (!refresh_entropy).then(|| self.entropy.clone());
        self.read_token_updates(bits);
        header.skip_probability = bits.flag().then(|| bits.literal(8) as u8);
        if !is_key {
            header.inter_probability = bits.literal(8) as u8;
            header.last_probability = bits.literal(8) as u8;
            header.golden_probability = bits.literal(8) as u8;
            if bits.flag() {
                self.entropy.luma_modes = std::array::from_fn(|_| bits.literal(8) as u8);
            }
            if bits.flag() {
                self.entropy.chroma_modes = std::array::from_fn(|_| bits.literal(8) as u8);
            }
            self.read_vector_updates(bits);
        }
        header
    }

    /// Writes the header of a predicted frame that changes nothing for those behind it.
    pub(super) fn write_header_without_changes(&self, bits: &mut BoolEncoder) -> FrameHeader {
        const SKIPPED: u8 = 1;
        const PREDICTED: u8 = 1;
        const FROM_LAST: u8 = 255;
        const DELTAS_OF_QUANTIZERS: u32 = 5;
        bits.flag(self.segmentation.enabled);
        if self.segmentation.enabled {
            // neither a new map nor new values
            bits.literal(0, 2);
        }
        bits.flag(self.filter.simple);
        // a filter of no strength
        bits.literal(0, 6);
        bits.literal(u32::from(self.filter.sharpness), 3);
        bits.flag(self.filter.deltas_enabled);
        if self.filter.deltas_enabled {
            bits.flag(false);
        }
        let partitions = 1;
        bits.literal(0, 2);
        bits.literal(0, 7);
        bits.literal(0, DELTAS_OF_QUANTIZERS);
        // neither the golden nor the alternate picture changes, in any way
        bits.literal(0, 2);
        bits.literal(0, 2 * 2);
        for sign in self.sign_bias {
            bits.flag(sign);
        }
        let (keeps_probabilities, refresh_last) = (true, true);
        bits.flag(keeps_probabilities);
        bits.flag(refresh_last);
        for &update in COEFF_UPDATE_PROBS.as_flattened().as_flattened().as_flattened() {
            bits.put(false, update);
        }
        bits.flag(true);
        for probability in [SKIPPED, PREDICTED, FROM_LAST, FROM_LAST] {
            bits.literal(u32::from(probability), 8);
        }
        // probabilities of the modes of luma and chroma
        bits.literal(0, 2);
        for &update in VECTOR_UPDATE_PROBS.as_flattened() {
            bits.put(false, update);
        }
        FrameHeader {
            partitions,
            quantizers: [Quantizers::default(); SEGMENTS],
            golden: Refresh::Keep,
            alternate: Refresh::Keep,
            refresh_last,
            is_isolated: false,
            skip_probability: Some(SKIPPED),
            inter_probability: PREDICTED,
            last_probability: FROM_LAST,
            golden_probability: FROM_LAST,
        }
    }

    /// Has to be called after every frame.
    pub(super) fn finish_frame(&mut self) {
        if let Some(saved) = self.saved_entropy.take() {
            self.entropy = saved;
        }
    }

    /// Returns whether something changed that lasts longer than this frame.
    fn read_segmentation(&mut self, bits: &mut impl Decisions) -> bool {
        let segmentation = &mut self.segmentation;
        segmentation.enabled = bits.flag();
        segmentation.update_map = false;
        if !segmentation.enabled {
            return false;
        }
        segmentation.update_map = bits.flag();
        let has_new_values = bits.flag();
        if has_new_values {
            segmentation.absolute = bits.flag();
            segmentation.quantizers = std::array::from_fn(|_| bits.optional_signed(7));
            segmentation.filter_levels = std::array::from_fn(|_| bits.optional_signed(6));
        }
        if segmentation.update_map {
            segmentation.tree = std::array::from_fn(|_| if bits.flag() { bits.literal(8) as u8 } else { u8::MAX });
        }
        segmentation.update_map || has_new_values
    }

    /// Returns whether something changed that lasts longer than this frame.
    fn read_filter(&mut self, bits: &mut impl Decisions) -> bool {
        let filter = &mut self.filter;
        filter.simple = bits.flag();
        filter.level = bits.literal(6) as i32;
        filter.sharpness = bits.literal(3) as u8;
        filter.deltas_enabled = bits.flag();
        let has_new_deltas = filter.deltas_enabled && bits.flag();
        if has_new_deltas {
            for delta in filter.reference_deltas.iter_mut().chain(&mut filter.mode_deltas) {
                if bits.flag() {
                    *delta = bits.signed(6);
                }
            }
        }
        has_new_deltas
    }

    fn read_quantizers(&self, bits: &mut impl Decisions) -> [Quantizers; SEGMENTS] {
        const MIN_LUMA_DC_AC: i32 = 8;
        const MAX_CHROMA_DC: i32 = 132;
        let lookup = |table: &[i16; 128], index: i32| {
            let entry = table.get(index.clamp(0, 127) as usize);
            entry.map_or(0, |&factor| i32::from(factor))
        };
        let base = bits.literal(7) as i32;
        let deltas: [i32; 5] = std::array::from_fn(|_| bits.optional_signed(4));
        let [luma_dc, second_dc, second_ac, chroma_dc, chroma_ac] = deltas;
        let segmentation = &self.segmentation;
        segmentation.quantizers.map(|segment| {
            let index = match (segmentation.enabled, segmentation.absolute) {
                (false, _) => base,
                (true, true) => segment,
                (true, false) => base + segment,
            };
            let index = index.clamp(0, 127);
            Quantizers {
                luma: [lookup(&DC_QUANT, index + luma_dc), lookup(&AC_QUANT, index)],
                luma_dc: [
                    lookup(&DC_QUANT, index + second_dc) * 2,
                    (lookup(&AC_QUANT, index + second_ac) * 155 / 100).max(MIN_LUMA_DC_AC),
                ],
                chroma: [
                    lookup(&DC_QUANT, index + chroma_dc).min(MAX_CHROMA_DC),
                    lookup(&AC_QUANT, index + chroma_ac),
                ],
            }
        })
    }

    fn read_token_updates(&mut self, bits: &mut impl Decisions) {
        let probabilities = self.entropy.tokens.as_flattened_mut().as_flattened_mut();
        let updates = COEFF_UPDATE_PROBS.as_flattened().as_flattened();
        let pairs = probabilities.as_flattened_mut().iter_mut().zip(updates.as_flattened());
        for (probability, &update) in pairs {
            if bits.bool(update) {
                *probability = bits.literal(8) as u8;
            }
        }
    }

    fn read_vector_updates(&mut self, bits: &mut impl Decisions) {
        let probabilities = self.entropy.vectors.as_flattened_mut().iter_mut();
        for (probability, &update) in probabilities.zip(VECTOR_UPDATE_PROBS.as_flattened()) {
            if bits.bool(update) {
                let value = bits.literal(7) as u8;
                *probability = if value == 0 { 1 } else { value << 1 };
            }
        }
    }

    /// Strength of the loop filter for a macroblock, by its segment, reference (0 for intra) and class of mode.
    pub(super) fn filter_level(&self, segment: usize, reference: usize, mode_delta: Option<usize>) -> u8 {
        const MAX_LEVEL: i32 = 63;
        let filter = &self.filter;
        let mut level = filter.level;
        // switches the filter off for the whole frame, whatever segments and adjustments say
        if level == 0 {
            return 0;
        }
        if self.segmentation.enabled {
            let of_segment = self.segmentation.filter_levels.get(segment).copied().unwrap_or(0);
            level = if self.segmentation.absolute {
                of_segment
            } else {
                level + of_segment
            };
            level = level.clamp(0, MAX_LEVEL);
        }
        if filter.deltas_enabled {
            level += filter.reference_deltas.get(reference).copied().unwrap_or(0);
            level += mode_delta
                .and_then(|index| filter.mode_deltas.get(index))
                .copied()
                .unwrap_or(0);
        }
        level.clamp(0, MAX_LEVEL) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decisions that are as likely as not, coded as in section 7 of RFC 6386.
    fn coded(flags: &[bool]) -> [u8; 16] {
        const TOP: u32 = 120;
        let (mut bottom, mut range, mut place) = (0_u128, 255_u128, TOP);
        for &flag in flags {
            let split = 1 + ((range - 1) >> 1);
            if flag {
                bottom += split << place;
                range -= split;
            } else {
                range = split;
            }
            while range < 128 {
                range <<= 1;
                place -= 1;
            }
        }
        bottom.to_be_bytes()
    }

    /// A predicted frame without segments; `last` are the decisions about references and probabilities.
    fn frame(has_new_deltas: bool, last: [bool; 10]) -> Vec<u8> {
        const SHOWN: u32 = 1 << 4;
        // the kind of the filter, its level and its sharpness behind the flag of the segments
        let mut flags = vec![false; 11];
        flags.push(has_new_deltas);
        if has_new_deltas {
            flags.push(true);
            flags.extend([false; 8]);
        }
        // partitions, quantiser and its differences
        flags.extend([false; 14]);
        flags.extend(last);
        let first = coded(&flags);
        let tag = 1 | SHOWN | (first.len() as u32) << 5;
        let mut data = tag.to_le_bytes()[..TAG_SIZE].to_vec();
        data.extend(first);
        data
    }

    #[test]
    fn frames_that_nothing_needs_are_known() {
        let nothing = [false; 10];
        assert!(is_isolated(&frame(false, nothing)));
        assert!(!is_isolated(&frame(true, nothing)));
        // signs of vectors are told anew in every frame
        let is_harmless = |place: usize| matches!(place, 6 | 7);
        for place in 2..nothing.len() {
            let mut last = nothing;
            last[place] = true;
            assert_eq!(is_isolated(&frame(false, last)), is_harmless(place), "{place}");
        }
        assert!(!is_isolated(&frame(false, nothing)[..10]));
        assert!(!is_isolated(&[]));
    }
}
