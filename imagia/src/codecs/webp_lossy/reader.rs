//! Reads the modes and the coefficients of a whole macroblock on one copy of the state of the bit reader, which stays in registers. What was
//! read near the end of the data is thrown away, and [`super::Vp8Decoder`] reads that macroblock again bit by bit.

use super::{
    MacroBlock, PreviousMacroBlock,
    arithmetic_decoder::{ArithmeticDecoder, State},
    common::{
        COEFF_BANDS, ChromaMode, DCT_CAT_BASE, IntraMode, KEYFRAME_BPRED_MODE_PROBS, KEYFRAME_UV_MODE_PROBS,
        KEYFRAME_YMODE_PROBS, LumaMode, PROB_DCT_CAT, Plane, Prob, Segment, ZIGZAG,
    },
    transform::iwht4x4,
};

pub(super) const BLOCK_LEN: usize = 16;
/// 16 blocks of luma, 4 of U and 4 of V.
pub(super) const BLOCKS: usize = 24;
pub(super) const FIRST_CHROMA_BLOCK: usize = 16;
/// Whether the blocks next to a macroblock have tokens: the one of the second transform of luma, 4 of luma, 2 of U and 2 of V.
type Contexts = [u8; 9];
const FIRST_CHROMA_CONTEXT: usize = 5;

const PLANES: usize = 4;
const CONTEXTS: usize = 3;
/// The probabilities of the 11 nodes of the token tree, padded so that an index is a shift.
type Nodes = [Prob; 16];
/// By the place of a coefficient in its block instead of its band; the one behind the last is never read from.
type PlaneProbs = [[Nodes; CONTEXTS]; BLOCK_LEN + 1];
pub(super) type TokenProbs = [PlaneProbs; PLANES];

pub(super) fn token_probs(nodes: &super::TokenProbTreeNodes) -> TokenProbs {
    core::array::from_fn(|plane| {
        core::array::from_fn(|place| {
            let band = usize::from(COEFF_BANDS[place.min(BLOCK_LEN - 1)]);
            core::array::from_fn(|context| {
                let mut probs = [0; 16];
                for (prob, node) in probs.iter_mut().zip(&nodes[plane][band][context]) {
                    *prob = node.prob;
                }
                probs
            })
        })
    })
}

/// The dequantised coefficients of a macroblock, all zero between two of them.
pub(super) struct Residuals {
    pub(super) blocks: [[i32; BLOCK_LEN]; BLOCKS],
    /// A bit for each block that has more than its first coefficient.
    pub(super) detailed: u32,
    /// A bit for each block that has any.
    pub(super) filled: u32,
}

impl Residuals {
    pub(super) const fn new() -> Self {
        Self {
            blocks: [[0; BLOCK_LEN]; BLOCKS],
            detailed: 0,
            filled: 0,
        }
    }

    pub(super) fn clear(&mut self) {
        let mut left = self.filled;
        while left != 0 {
            self.blocks[left.trailing_zeros() as usize % BLOCKS] = [0; BLOCK_LEN];
            left &= left - 1;
        }
        (self.detailed, self.filled) = (0, 0);
    }

    /// For blocks that were filled in from elsewhere.
    pub(super) fn mark_blocks(&mut self) {
        (self.detailed, self.filled) = (0, 0);
        for (i, block) in self.blocks.iter().enumerate() {
            let is_detailed = block[1..].iter().any(|&c| c != 0);
            self.detailed |= u32::from(is_detailed) << i;
            self.filled |= u32::from(is_detailed || block[0] != 0) << i;
        }
    }
}

/// Bytes that have to be left behind a macroblock, so that nothing it was read from lay behind the end.
const MARGIN: usize = 16;
/// Where the value is compared with the split. What lies below are bits that were not needed yet.
const SPLIT_SHIFT: i32 = 56;
const CHUNK_BITS: i32 = 32;

/// What a range below 128 is shifted by, and the one that comes out. Both are of the range less one.
const RENORMALIZED: [[u8; 256]; 2] = {
    let mut tables = [[0; 256]; 2];
    let mut less_one = 0;
    while less_one < 255 {
        let shift = (less_one as u8 + 1).leading_zeros();
        tables[0][less_one] = shift as u8;
        tables[1][less_one] = (((less_one + 1) << shift) - 1) as u8;
        less_one += 1;
    }
    tables
};

/// The state of an [`ArithmeticDecoder`] in the shape that takes the fewest steps for a bit.
struct Bits<'a> {
    data: &'a [u8],
    /// The first byte that is not in `value`.
    next: usize,
    /// The place of the current bit is fixed here, the value moves up with every one.
    value: u64,
    /// The range less one.
    range: u32,
    /// How many bits of `value` below [`SPLIT_SHIFT`] are valid. One takes 7 at most.
    bit_count: i32,
}

impl<'a> Bits<'a> {
    #[inline(always)]
    fn new(data: &'a [u8], state: &State) -> Option<Self> {
        // only damaged data begins with more than the range, and then the value grows out of its bits
        if state.value >> (state.bit_count + 8) != 0 {
            return None;
        }
        let align = SPLIT_SHIFT - CHUNK_BITS;
        let mut bits = Self {
            data,
            next: state.chunk_index * 4,
            value: state.value << align << (CHUNK_BITS - state.bit_count),
            range: state.range - 1,
            bit_count: state.bit_count,
        };
        bits.refill();
        (bits.value >> SPLIT_SHIFT < u64::from(state.range)).then_some(bits)
    }

    /// `None` when the end of the data is near.
    #[inline(always)]
    fn into_state(mut self) -> Option<State> {
        if self.next + MARGIN > self.data.len() {
            return None;
        }
        self.refill();
        let consumed = self.next as i64 * 8 - 8 - i64::from(self.bit_count);
        // the fewest that have all of the next 8 bits: a split was taken off these already
        let chunks = (consumed + 8 + i64::from(CHUNK_BITS) - 1) / i64::from(CHUNK_BITS);
        let bit_count = (chunks * i64::from(CHUNK_BITS) - 8 - consumed) as i32;
        Some(State {
            chunk_index: chunks as usize,
            value: self.value >> (SPLIT_SHIFT - bit_count),
            range: self.range + 1,
            bit_count,
        })
    }

    /// Makes at least 48 bits valid.
    #[inline(always)]
    fn refill(&mut self) {
        let Some(bytes) = self.data.get(self.next..).and_then(|rest| rest.first_chunk::<8>()) else {
            // what follows is thrown away
            self.next = self.data.len();
            self.bit_count = SPLIT_SHIFT;
            return;
        };
        // bits that do not make a whole byte come a second time, in the same place
        self.value |= u64::from_be_bytes(*bytes) >> (self.bit_count + 8);
        let taken = (SPLIT_SHIFT - 1 - self.bit_count) >> 3;
        self.next += taken as usize;
        self.bit_count += 8 * taken;
    }

    /// Goes on with the part of the range that a bit left, less one.
    #[inline(always)]
    fn renormalize(&mut self, range: u32) {
        let index = (range & 0xFF) as usize;
        let shift = RENORMALIZED[0][index];
        self.range = u32::from(RENORMALIZED[1][index]);
        self.value <<= shift;
        self.bit_count -= i32::from(shift);
    }

    #[inline(always)]
    fn read(&mut self, prob: Prob) -> bool {
        let split = (self.range * u32::from(prob)) >> 8;
        let edge = u64::from(split + 1) << SPLIT_SHIFT;
        if self.value >= edge {
            self.value -= edge;
            self.renormalize(self.range - split - 1);
            true
        } else {
            self.renormalize(split);
            false
        }
    }

    /// The same without a branch, for bits that are hard to foretell.
    #[inline(always)]
    fn read_even(&mut self, prob: Prob) -> u32 {
        let split = (self.range * u32::from(prob)) >> 8;
        let edge = u64::from(split + 1) << SPLIT_SHIFT;
        let is_set = self.value >= edge;
        self.value -= core::hint::select_unpredictable(is_set, edge, 0);
        self.renormalize(core::hint::select_unpredictable(is_set, self.range - split - 1, split));
        u32::from(is_set)
    }

    /// `value` with the sign that comes next. Half of the range is at least 64, and only the first bit of a partition would find a whole one of 128.
    #[inline(always)]
    fn read_sign(&mut self, value: i32) -> i32 {
        let edge = u64::from((self.range >> 1) + 1) << SPLIT_SHIFT;
        let is_set = self.value >= edge;
        self.value = (self.value - core::hint::select_unpredictable(is_set, edge, 0)) << 1;
        self.bit_count -= 1;
        self.range = (self.range - u32::from(is_set)) | 1;
        let sign = -i32::from(is_set);
        (value ^ sign) - sign
    }

    /// A coefficient of 2 or more: the token tree below its third node, then the extra bits of its category.
    #[inline(always)]
    fn read_large(&mut self, p: &Nodes) -> i32 {
        if !self.read(p[3]) {
            return if self.read(p[4]) {
                3 + self.read_even(p[5]) as i32
            } else {
                2
            };
        }
        self.refill();
        let category = if self.read(p[6]) {
            let high = self.read_even(p[8]) as usize;
            2 + 2 * high + self.read_even(p[9 + high]) as usize
        } else {
            self.read_even(p[7]) as usize
        };
        self.refill();
        let mut extra = 0;
        for &prob in PROB_DCT_CAT[category].iter().take_while(|&&prob| prob != 0) {
            extra = 2 * extra + self.read_even(prob);
        }
        i32::from(DCT_CAT_BASE[category]) + extra as i32
    }

    /// The tokens of a block; gives the place behind its last coefficient, or `first` without any token but the end.
    #[inline(always)]
    fn read_block(
        &mut self,
        probs: &PlaneProbs,
        first: usize,
        context: usize,
        quant: [i32; 2],
        block: &mut [i32; BLOCK_LEN],
    ) -> usize {
        let mut n = first;
        let mut p = &probs[n][context];
        while n < BLOCK_LEN {
            self.refill();
            if !self.read(p[0]) {
                return n;
            }
            while !self.read(p[1]) {
                n += 1;
                p = &probs[n][0];
                if n == BLOCK_LEN {
                    return n;
                }
                self.refill();
            }
            let factor = quant[usize::from(n > 0)];
            let place = usize::from(ZIGZAG[n]);
            n += 1;
            let value = if self.read(p[2]) {
                let value = self.read_large(p);
                p = &probs[n][2];
                value
            } else {
                p = &probs[n][1];
                1
            };
            block[place] = self.read_sign(value) * factor;
        }
        n
    }

    /// The blocks of a plane of `SIDE * SIDE`; gives a bit for each that has tokens, and one for each that has more than a DC.
    #[inline(always)]
    fn read_plane<const SIDE: usize>(
        &mut self,
        probs: &PlaneProbs,
        first: usize,
        quant: [i32; 2],
        (top, left): (&mut [u8; SIDE], &mut [u8; SIDE]),
        blocks: &mut [[[i32; BLOCK_LEN]; SIDE]],
    ) -> (u32, u32) {
        let (mut filled, mut detailed) = (0, 0);
        let mut bit = 1;
        for (row, left) in blocks.iter_mut().zip(left) {
            let mut before = *left;
            for (block, above) in row.iter_mut().zip(top.iter_mut()) {
                let end = self.read_block(probs, first, usize::from(*above + before), quant, block);
                before = u8::from(end > first);
                *above = before;
                filled |= if end > first { bit } else { 0 };
                detailed |= if end > 1 { bit } else { 0 };
                bit <<= 1;
            }
            *left = before;
        }
        (filled, detailed)
    }

    #[inline(always)]
    fn read_residuals(
        &mut self,
        probs: &TokenProbs,
        segment: &Segment,
        has_y2: bool,
        [top, left]: [&mut Contexts; 2],
        out: &mut Residuals,
    ) -> bool {
        let mut flat = 0;
        let (mut plane, mut first) = (Plane::YCoeff0, 0);
        if has_y2 {
            let mut block = [0; BLOCK_LEN];
            let quant = [i32::from(segment.y2dc), i32::from(segment.y2ac)];
            let end = self.read_block(
                &probs[Plane::Y2 as usize],
                0,
                usize::from(top[0] + left[0]),
                quant,
                &mut block,
            );
            (top[0], left[0]) = (u8::from(end > 0), u8::from(end > 0));
            if end > 0 {
                iwht4x4(&mut block);
                for (i, (out, &dc)) in out.blocks.iter_mut().zip(&block).enumerate() {
                    out[0] = dc;
                    flat |= u32::from(dc != 0) << i;
                }
            }
            (plane, first) = (Plane::YCoeff1, 1);
        }
        let [_, y_top @ .., _, _, _, _] = top;
        let [_, y_left @ .., _, _, _, _] = left;
        let (luma, chroma) = out.blocks.split_at_mut(FIRST_CHROMA_BLOCK);
        let quant = [i32::from(segment.ydc), i32::from(segment.yac)];
        (out.filled, out.detailed) =
            self.read_plane::<4>(&probs[plane as usize], first, quant, (y_top, y_left), luma.as_chunks_mut().0);
        out.filled |= flat;
        let quant = [i32::from(segment.uvdc), i32::from(segment.uvac)];
        let probs = &probs[Plane::Chroma as usize];
        for (i, blocks) in chroma.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let at = FIRST_CHROMA_CONTEXT + 2 * i;
            let (Some(top), Some(left)) = (top[at..].first_chunk_mut(), left[at..].first_chunk_mut()) else {
                break;
            };
            let (filled, detailed) = self.read_plane::<2>(probs, 0, quant, (top, left), blocks.as_chunks_mut().0);
            out.filled |= filled << (FIRST_CHROMA_BLOCK + 4 * i);
            out.detailed |= detailed << (FIRST_CHROMA_BLOCK + 4 * i);
        }
        out.filled != 0
    }

    #[inline(always)]
    fn read_luma_mode(&mut self) -> LumaMode {
        let p = &KEYFRAME_YMODE_PROBS;
        if !self.read(p[0]) {
            return LumaMode::B;
        }
        if self.read(p[1]) {
            if self.read(p[3]) { LumaMode::TM } else { LumaMode::H }
        } else if self.read(p[2]) {
            LumaMode::V
        } else {
            LumaMode::DC
        }
    }

    #[inline(always)]
    fn read_block_mode(&mut self, p: &[Prob; 9]) -> IntraMode {
        if !self.read(p[0]) {
            IntraMode::DC
        } else if !self.read(p[1]) {
            IntraMode::TM
        } else if !self.read(p[2]) {
            IntraMode::VE
        } else if !self.read(p[3]) {
            if !self.read(p[4]) {
                IntraMode::HE
            } else if self.read(p[5]) {
                IntraMode::VR
            } else {
                IntraMode::RD
            }
        } else if !self.read(p[6]) {
            IntraMode::LD
        } else if !self.read(p[7]) {
            IntraMode::VL
        } else if self.read(p[8]) {
            IntraMode::HU
        } else {
            IntraMode::HD
        }
    }

    #[inline(always)]
    fn read_chroma_mode(&mut self) -> ChromaMode {
        let p = &KEYFRAME_UV_MODE_PROBS;
        if !self.read(p[0]) {
            ChromaMode::DC
        } else if !self.read(p[1]) {
            ChromaMode::V
        } else if self.read(p[2]) {
            ChromaMode::TM
        } else {
            ChromaMode::H
        }
    }

    #[inline(always)]
    fn read_modes(&mut self, probs: &HeaderProbs, [top, left]: [&mut [IntraMode; 4]; 2]) -> MacroBlock {
        let mut mb = MacroBlock::default();
        self.refill();
        if let Some(p) = probs.segment {
            let high = self.read(p[0]);
            let low = self.read(p[1 + usize::from(high)]);
            mb.segmentid = 2 * u8::from(high) + u8::from(low);
        }
        mb.coeffs_skipped = probs.skip.is_some_and(|prob| self.read(prob));
        mb.luma_mode = self.read_luma_mode();
        self.refill();
        if let Some(mode) = mb.luma_mode.into_intra() {
            (*top, *left) = ([mode; 4], [mode; 4]);
        } else {
            for (row, left) in mb.bpred.as_chunks_mut::<4>().0.iter_mut().zip(left) {
                let mut before = *left;
                for (mode, above) in row.iter_mut().zip(top.iter_mut()) {
                    self.refill();
                    before = self.read_block_mode(&KEYFRAME_BPRED_MODE_PROBS[*above as usize][before as usize]);
                    (*mode, *above) = (before, before);
                }
                *left = before;
            }
        }
        self.refill();
        mb.chroma_mode = self.read_chroma_mode();
        mb
    }
}

/// The probabilities of a frame for what stands in front of the modes of a macroblock, when it does.
pub(super) struct HeaderProbs {
    pub(super) segment: Option<[Prob; 3]>,
    pub(super) skip: Option<Prob>,
}

/// Compiled once for any processor and once for those with shifts that leave the flags alone.
macro_rules! with_bmi2 {
    ($(#[$doc:meta])* fn $name:ident / $native:ident($($arg:ident: $type:ty),* $(,)?) -> $out:ty $body:block) => {
        #[cfg(target_arch = "x86_64")]
        #[target_feature(enable = "bmi1,bmi2,lzcnt")]
        fn $native($($arg: $type),*) -> $out $body

        $(#[$doc])*
        pub(super) fn $name($($arg: $type),*) -> $out {
            #[cfg(target_arch = "x86_64")]
            if crate::cpu::cpu_has!("bmi1") && crate::cpu::cpu_has!("bmi2") && crate::cpu::cpu_has!("lzcnt") {
                // SAFETY: both features were detected on this processor.
                return unsafe { $native($($arg),*) };
            }
            $body
        }
    };
}

with_bmi2! {
    /// The coefficients of a macroblock into `out`, which has to be clear, and whether there are any. `None` near the end of the data: `out`
    /// and the contexts are of no use then.
    fn read_residuals / read_residuals_bmi2(
        decoder: &mut ArithmeticDecoder,
        probs: &TokenProbs,
        segment: &Segment,
        has_y2: bool,
        contexts: [&mut Contexts; 2],
        out: &mut Residuals,
    ) -> Option<bool> {
        let (data, state) = decoder.fast_parts()?;
        let mut bits = Bits::new(data, state)?;
        let is_coded = bits.read_residuals(probs, segment, has_y2, contexts, out);
        decoder.go_on_from(bits.into_state()?);
        Some(is_coded)
    }
}

with_bmi2! {
    /// The header of a macroblock; `None` near the end of the data, where nothing changed.
    fn read_modes / read_modes_bmi2(
        decoder: &mut ArithmeticDecoder,
        probs: &HeaderProbs,
        top: &mut PreviousMacroBlock,
        left: &mut PreviousMacroBlock,
    ) -> Option<MacroBlock> {
        let (data, state) = decoder.fast_parts()?;
        let mut bits = Bits::new(data, state)?;
        let (mut new_top, mut new_left) = (top.bpred, left.bpred);
        let mb = bits.read_modes(probs, [&mut new_top, &mut new_left]);
        decoder.go_on_from(bits.into_state()?);
        (top.bpred, left.bpred) = (new_top, new_left);
        Some(mb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prelude::*;

    fn noise(seed: u64) -> impl Iterator<Item = u8> {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        core::iter::repeat_with(move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 32) as u8
        })
    }

    #[test]
    fn bits_are_read_like_by_the_decoder() {
        for seed in 1..60 {
            let chunks: Vec<[u8; 4]> = core::iter::once(0).chain(noise(seed)).zip(0..1200).map(|(byte, _)| byte).collect::<Vec<u8>>().as_chunks().0.to_vec();
            let len = chunks.len() * 4;
            let mut decoder = ArithmeticDecoder::new();
            assert!(decoder.init(chunks, len).is_ok());
            let mut probs = noise(seed + 100).map(|prob| if seed % 3 == 0 { prob | 0xF0 } else { prob.max(1) });
            for round in 0..40 {
                let mut expected = Vec::new();
                let (data, state) = decoder.fast_parts().unwrap();
                let mut bits = Bits::new(data, state).unwrap();
                let mut reads = Vec::new();
                for i in 0..round {
                    bits.refill();
                    let prob = probs.next().unwrap();
                    let bit = match i % 3 {
                        _ if i == 0 => bits.read(prob),
                        0 => bits.read_even(prob) != 0,
                        1 => bits.read(prob),
                        _ => bits.read_sign(1) < 0,
                    };
                    expected.push(bit);
                    reads.push(if i % 3 == 2 { 128 } else { prob });
                }
                let after = bits.into_state().unwrap();
                let read: Vec<bool> = reads
                    .iter()
                    .map(|&prob| decoder.read_bool(prob).or_accumulate(&mut decoder.start_accumulated_result()))
                    .collect();
                assert_eq!(read, expected, "seed {seed}, round {round}");
                decoder.go_on_from(after);
            }
        }
    }

    /// Data that begins with more than the range gives ones and a value that grows until its upper bits are lost.
    #[test]
    fn a_value_above_the_range_is_left_to_the_decoder() {
        let chunks = vec![[0xFF; 4]; 200];
        let len = chunks.len() * 4;
        let mut decoder = ArithmeticDecoder::new();
        assert!(decoder.init(chunks, len).is_ok());
        for (i, prob) in noise(1).take(600).enumerate() {
            let prob = prob.max(1);
            let (data, state) = decoder.fast_parts().unwrap();
            let expected = Bits::new(data, state).map(|mut bits| bits.read(prob));
            assert!(expected.is_none() || i > 20, "bit {i}");
            let bit = decoder.read_bool(prob).or_accumulate(&mut decoder.start_accumulated_result());
            assert_eq!(expected.unwrap_or(bit), bit, "bit {i}");
        }
    }
}
