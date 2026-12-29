//! Coefficients of blocks: reading, prediction of intra blocks from their neighbours and quantization.

use super::{
    header::{Layer, signed},
    tables,
};
use crate::decoders::common::blocks::{
    Block,
    bits::{BitReader, CodeTable},
    scan::{ALTERNATE_VERTICAL, ZIGZAG},
};

/// Blocks of a macroblock: four of luma, two of chroma.
pub(super) const BLOCKS: usize = 6;
pub(super) const LUMA_BLOCKS: usize = 4;
const ESCAPE: tables::Code<(u8, u8, u8)> = (0b11, 7, (0, 0, 0));
const BLOCK_SIZE: usize = 64;
const TOO_MANY: &str = "number of coefficients";
const LARGEST_COEFFICIENT: i32 = 2047;
/// DC coefficient that stands for a neighbour that is not there.
const MIDDLE_DC: i32 = 1024;

/// Last coefficients of a block, which the next blocks are predicted from.
#[derive(Clone, Copy, Default)]
pub(super) struct Edge {
    dc: i16,
    row: [i16; 7],
    column: [i16; 7],
}

/// Block that another one is predicted from, with the quantizer of its macroblock.
pub(super) type Neighbour<'e> = Option<(&'e Edge, i32)>;

pub(super) struct IntraNeighbours<'e> {
    pub(super) left: Neighbour<'e>,
    pub(super) above_left: Neighbour<'e>,
    pub(super) above: Neighbour<'e>,
}

/// The ways to write coefficients. A trait instead of closures, as those are not inlined into two loops.
trait Syntax {
    /// Whether it is the last coefficient, the zeros before it and its level.
    fn next(&self, codes: &Coefficients, bits: &mut BitReader<'_>) -> Result<(bool, usize, i32), &'static str>;
}

/// That of MPEG-4.
struct ThreeEscapes;

impl Syntax for ThreeEscapes {
    #[inline]
    fn next(&self, codes: &Coefficients, bits: &mut BitReader<'_>) -> Result<(bool, usize, i32), &'static str> {
        codes.next(bits)
    }
}

/// That of H.263, which has another way to write what has no code.
#[cfg(feature = "h263")]
impl Syntax for EscapedLevel {
    #[inline(always)]
    #[expect(clippy::inline_always, reason = "as a call it costs a sixth of the time of H.263")]
    fn next(&self, codes: &Coefficients, bits: &mut BitReader<'_>) -> Result<(bool, usize, i32), &'static str> {
        let (last, run, level) = codes.code(bits)?;
        if level > 0 {
            let level = i32::from(level);
            return Ok((last != 0, usize::from(run), if bits.flag() { -level } else { level }));
        }
        let size = match self {
            Self::Sized if bits.flag() => 11,
            Self::Sized => 7,
            Self::Byte | Self::ByteOrLonger => 8,
        };
        let is_last = bits.flag();
        let run = bits.read(6) as usize;
        let level = (bits.read(size) << (32 - size)) as i32 >> (32 - size);
        if *self == Self::ByteOrLonger && level == i32::from(i8::MIN) {
            // the lower 5 of the 11 bits come first
            let low = bits.read(5);
            let level = ((bits.read(6) << 5 | low) << 21) as i32 >> 21;
            return if level == 0 {
                Err("escaped coefficient")
            } else {
                Ok((is_last, run, level))
            };
        }
        // the lowest number is reserved, but not in Flash videos, whose encoders write it as well as zeros
        if *self != Self::Sized && (level == 0 || level == -(1 << (size - 1))) {
            return Err("escaped coefficient");
        }
        Ok((is_last, run, level))
    }
}

struct Coefficients {
    codes: CodeTable<(u8, u8, u8)>,
    /// Largest level for a run and the other way round, by whether the coefficient is the last one.
    levels: [[u8; 64]; 2],
    runs: [[u8; 64]; 2],
}

impl Coefficients {
    fn new(codes: &[tables::Code<(u8, u8, u8)>]) -> Self {
        let mut levels = [[0; 64]; 2];
        let mut runs = [[0; 64]; 2];
        for &(_, _, (last, run, level)) in codes {
            let largest = &mut levels[usize::from(last)][usize::from(run)];
            *largest = level.max(*largest);
            let longest = &mut runs[usize::from(last)][usize::from(level)];
            *longest = run.max(*longest);
        }
        Self {
            codes: CodeTable::new(codes.iter().copied().chain([ESCAPE])),
            levels,
            runs,
        }
    }

    fn code(&self, bits: &mut BitReader<'_>) -> Result<(u8, u8, u8), &'static str> {
        self.codes.read(bits).ok_or("code of a coefficient")
    }

    #[inline]
    fn next(&self, bits: &mut BitReader<'_>) -> Result<(bool, usize, i32), &'static str> {
        let (last, run, level) = self.code(bits)?;
        let (last, run, level) = if level > 0 {
            (last, run, level)
        } else if bits.flag() {
            if bits.flag() {
                return Self::escaped(bits);
            }
            let (last, run, level) = self.code(bits)?;
            let more = self.runs[usize::from(last)][usize::from(level)];
            (last, run + more + 1, level)
        } else {
            let (last, run, level) = self.code(bits)?;
            let more = self.levels[usize::from(last)][usize::from(run)];
            (last, run, level + more)
        };
        let level = i32::from(level);
        Ok((last != 0, usize::from(run), if bits.flag() { -level } else { level }))
    }

    fn escaped(bits: &mut BitReader<'_>) -> Result<(bool, usize, i32), &'static str> {
        let last = bits.flag();
        let run = bits.read(6) as usize;
        let first_marker = bits.flag();
        let level = (bits.read(12) << 20) as i32 >> 20;
        let is_valid = first_marker && bits.flag() && level != 0 && level >= -LARGEST_COEFFICIENT;
        if is_valid {
            Ok((last, run, level))
        } else {
            Err("escaped coefficient")
        }
    }

    /// Hands the coefficients from the one with the index `start` on to `put`, with their indices.
    #[inline]
    fn read(
        &self,
        bits: &mut BitReader<'_>,
        start: usize,
        syntax: &impl Syntax,
        mut put: impl FnMut(usize, i32),
    ) -> Result<(), &'static str> {
        let mut index = start;
        loop {
            let (is_last, run, level) = syntax.next(self, bits)?;
            index += run;
            if index >= BLOCK_SIZE {
                return Err(TOO_MANY);
            }
            put(index, level);
            index += 1;
            if is_last {
                return Ok(());
            }
        }
    }
}

pub(super) struct BlockReader {
    intra: Coefficients,
    inter: Coefficients,
    #[cfg(feature = "h263")]
    alternative: Coefficients,
    luma_sizes: CodeTable<u8>,
    chroma_sizes: CodeTable<u8>,
}

/// How the intra blocks of a macroblock are coded.
#[derive(Clone, Copy)]
pub(super) struct IntraMode {
    pub(super) quantizer: i32,
    /// DC coefficients have codes of their own.
    pub(super) has_dc_codes: bool,
    /// The difference of the DC coefficient if it stood in another place.
    pub(super) known_dc: Option<i32>,
    pub(super) predicts_ac: bool,
    pub(super) alternate_scan: bool,
}

pub(super) const fn dc_scaler(quantizer: i32, is_luma: bool) -> i32 {
    match (quantizer, is_luma) {
        (..5, _) => 8,
        (5..9, true) => 2 * quantizer,
        (9..25, true) => quantizer + 8,
        (_, true) => 2 * quantizer - 16,
        (5..25, false) => i32::midpoint(quantizer, 13),
        (_, false) => quantizer - 6,
    }
}

/// How H.263 writes the level of a coefficient that has no code.
#[cfg(feature = "h263")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EscapedLevel {
    Byte,
    /// A bit chooses between 7 and 11 bits, the dialect of Sorenson.
    Sized,
    /// A byte, whose reserved value announces 11 bits (annex T).
    ByteOrLonger,
}

/// How the blocks of a picture of H.263 are coded.
#[cfg(feature = "h263")]
#[derive(Clone, Copy)]
pub(super) struct ShortCodes {
    pub(super) escapes: EscapedLevel,
    /// Inter blocks may use the codes that annex I has for intra blocks (annex S).
    pub(super) has_alternative: bool,
}

/// Division to the nearest number, halves away from zero.
const fn rounded(value: i32, divisor: i32) -> i32 {
    let half = divisor / 2;
    if value < 0 {
        (value - half) / divisor
    } else {
        (value + half) / divisor
    }
}

impl BlockReader {
    pub(super) fn new() -> Self {
        Self {
            intra: Coefficients::new(&tables::INTRA_COEFFICIENTS),
            inter: Coefficients::new(&tables::INTER_COEFFICIENTS),
            #[cfg(feature = "h263")]
            alternative: Coefficients::new(&tables::ALTERNATIVE_COEFFICIENTS),
            luma_sizes: CodeTable::new(tables::LUMA_DC_SIZES),
            chroma_sizes: CodeTable::new(tables::CHROMA_DC_SIZES),
        }
    }

    /// Difference of a DC coefficient to its prediction.
    pub(super) fn read_dc(&self, bits: &mut BitReader<'_>, is_luma: bool) -> Result<i32, &'static str> {
        let sizes = if is_luma { &self.luma_sizes } else { &self.chroma_sizes };
        let size = u32::from(sizes.read(bits).ok_or("size of a DC coefficient")?);
        let difference = signed(bits, size);
        if size > 8 && !bits.flag() {
            return Err("marker bit of a DC coefficient");
        }
        Ok(difference)
    }

    /// Reads and predicts an intra block and leaves it ready for the transform.
    pub(super) fn read_intra(
        &self,
        bits: &mut BitReader<'_>,
        layer: &Layer,
        mode: IntraMode,
        (is_luma, is_coded): (bool, bool),
        neighbours: &IntraNeighbours<'_>,
        block: &mut Block,
    ) -> Result<Edge, &'static str> {
        let dc_of = |neighbour: Neighbour<'_>| neighbour.map_or(MIDDLE_DC, |(edge, _)| i32::from(edge.dc));
        let (left, corner, above) = (
            dc_of(neighbours.left),
            dc_of(neighbours.above_left),
            dc_of(neighbours.above),
        );
        let from_above = (left - corner).abs() < (corner - above).abs();
        let scan = match (mode.alternate_scan, mode.predicts_ac, from_above) {
            (true, ..) | (_, true, false) => &ALTERNATE_VERTICAL,
            (_, true, true) => &tables::ALTERNATE_HORIZONTAL,
            _ => &ZIGZAG,
        };
        block.fill(0);
        if mode.has_dc_codes {
            block[0] = match mode.known_dc {
                Some(difference) => difference,
                None => self.read_dc(bits, is_luma)?,
            };
        }
        if is_coded {
            let put = |index: usize, level| block[usize::from(scan[index])] = level;
            self.intra
                .read(bits, usize::from(mode.has_dc_codes), &ThreeEscapes, put)?;
        }

        let scaler = dc_scaler(mode.quantizer, is_luma);
        block[0] += rounded(if from_above { above } else { left }, scaler);
        if mode.predicts_ac {
            let source = if from_above { neighbours.above } else { neighbours.left };
            if let Some((edge, quantizer)) = source {
                let (values, step) = if from_above { (&edge.row, 1) } else { (&edge.column, 8) };
                for (index, &value) in (1..).zip(values) {
                    let place = &mut block[index * step];
                    let sum = *place + rounded(i32::from(value) * quantizer, mode.quantizer);
                    *place = sum.clamp(-LARGEST_COEFFICIENT - 1, LARGEST_COEFFICIENT);
                }
            }
        }
        let dc = (block[0] * scaler).clamp(0, LARGEST_COEFFICIENT);
        let edge = Edge {
            dc: dc as i16,
            row: std::array::from_fn(|index| block[index + 1] as i16),
            column: std::array::from_fn(|index| block[(index + 1) * 8] as i16),
        };
        if let Some([matrix, _]) = &layer.matrices {
            scale(block, matrix, |level| 2 * level * mode.quantizer);
            block[0] = dc;
            control_mismatch(block);
        } else {
            scale_uniform(block, mode.quantizer);
            block[0] = dc;
        }
        Ok(edge)
    }

    /// Reads an intra block only to see whether it is valid.
    pub(super) fn skip_intra(
        &self,
        bits: &mut BitReader<'_>,
        mode: IntraMode,
        (is_luma, is_coded): (bool, bool),
    ) -> Result<(), &'static str> {
        if mode.has_dc_codes && mode.known_dc.is_none() {
            self.read_dc(bits, is_luma)?;
        }
        if is_coded {
            let start = usize::from(mode.has_dc_codes);
            self.intra.read(bits, start, &ThreeEscapes, |_, _| {})?;
        }
        Ok(())
    }

    /// Reads differences to a prediction only to see whether they are valid.
    pub(super) fn skip_inter(&self, bits: &mut BitReader<'_>) -> Result<(), &'static str> {
        self.inter.read(bits, 0, &ThreeEscapes, |_, _| {})
    }

    /// Reads a block of H.263, ready for the transform.
    #[cfg(feature = "h263")]
    pub(super) fn read_short(
        &self,
        bits: &mut BitReader<'_>,
        (is_intra, is_coded): (bool, bool),
        quantizer: i32,
        codes: ShortCodes,
        block: &mut Block,
    ) -> Result<(), &'static str> {
        const MIDDLE_DC_CODE: u32 = 0xFF;
        block.fill(0);
        let dc = is_intra.then(|| match bits.read(8) {
            MIDDLE_DC_CODE => MIDDLE_DC,
            code => code as i32 * 8,
        });
        if is_coded {
            let start = bits.clone();
            let result = self
                .inter
                .read(bits, usize::from(is_intra), &codes.escapes, |index, level| {
                    block[usize::from(ZIGZAG[index])] = level;
                });
            if codes.has_alternative && !is_intra && result == Err(TOO_MANY) {
                *bits = start;
                block.fill(0);
                self.read_alternative(bits, codes.escapes, &ZIGZAG, block)?;
            } else {
                result?;
            }
            scale_uniform(block, quantizer);
        }
        if let Some(dc) = dc {
            block[0] = dc;
        }
        Ok(())
    }

    /// Reads levels with the codes for intra blocks of H.263 with prediction of coefficients (annex I) into an empty block.
    #[cfg(feature = "h263")]
    #[inline(never)]
    pub(super) fn read_alternative(
        &self,
        bits: &mut BitReader<'_>,
        escapes: EscapedLevel,
        scan: &[u8; 64],
        block: &mut Block,
    ) -> Result<(), &'static str> {
        self.alternative.read(bits, 0, &escapes, |index, level| {
            block[usize::from(scan[index])] = level;
        })
    }

    /// Reads the differences to a prediction, ready for the transform.
    pub(super) fn read_inter(
        &self,
        bits: &mut BitReader<'_>,
        layer: &Layer,
        quantizer: i32,
        alternate_scan: bool,
        block: &mut Block,
    ) -> Result<(), &'static str> {
        block.fill(0);
        let scan = if alternate_scan { &ALTERNATE_VERTICAL } else { &ZIGZAG };
        self.inter.read(bits, 0, &ThreeEscapes, |index, level| {
            block[usize::from(scan[index])] = level;
        })?;
        match &layer.matrices {
            Some([_, matrix]) => {
                scale(block, matrix, |level| (2 * level + level.signum()) * quantizer);
                control_mismatch(block);
            }
            None => scale_uniform(block, quantizer),
        }
        Ok(())
    }
}

#[inline]
fn scale(block: &mut Block, matrix: &[u8; 64], step: impl Fn(i32) -> i32) {
    for (value, &weight) in block.iter_mut().zip(matrix) {
        *value = (step(*value) * i32::from(weight) / 16).clamp(-LARGEST_COEFFICIENT - 1, LARGEST_COEFFICIENT);
    }
}

/// The first method of quantization, that of H.263.
pub(super) fn scale_uniform(block: &mut Block, quantizer: i32) {
    let offset = (quantizer - 1) | 1;
    for value in block {
        let scaled = 2 * quantizer * *value + value.signum() * offset;
        *value = scaled.clamp(-LARGEST_COEFFICIENT - 1, LARGEST_COEFFICIENT);
    }
}

fn control_mismatch(block: &mut Block) {
    if block.iter().sum::<i32>() % 2 == 0 {
        block[63] ^= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "h263")]
    fn read_short_block(data: &[u8], codes: ShortCodes) -> Result<Block, &'static str> {
        let mut block = [0; 64];
        let reader = BlockReader::new();
        reader.read_short(&mut BitReader::new(data), (false, true), 1, codes, &mut block)?;
        Ok(block)
    }

    #[cfg(feature = "h263")]
    #[test]
    fn long_levels_follow_the_reserved_one() {
        // escape, last, no zeros before it, -128, then 200 as 01000 and 000110
        let data = [0b0000_0111, 0b0000_0010, 0b0000_0001, 0b0000_0011, 0];
        let codes = |escapes| ShortCodes {
            escapes,
            has_alternative: false,
        };
        let block = read_short_block(&data, codes(EscapedLevel::ByteOrLonger)).unwrap();
        assert_eq!(block[0], 401);
        read_short_block(&data, codes(EscapedLevel::Byte)).unwrap_err();
    }

    #[cfg(feature = "h263")]
    #[test]
    fn flash_videos_use_the_reserved_levels() {
        let codes = ShortCodes {
            escapes: EscapedLevel::Sized,
            has_alternative: false,
        };
        // escape with 7 bits, last, no zeros before it, -64 and 0
        let block = read_short_block(&[0b0000_0110, 0b1000_0001, 0, 0], codes).unwrap();
        assert_eq!(block[0], -129);
        read_short_block(&[0b0000_0110, 0b1000_0000, 0, 0], codes).unwrap();
    }

    #[cfg(feature = "h263")]
    #[test]
    fn too_many_coefficients_have_the_alternative_codes() {
        // 26 zeros and a 1 for inter blocks, a 21 at once for the others
        let long_run = (0b0101_0111_u64, 12, 0_u64);
        let last = (0b0111_u64, 4, 0);
        let fields = [long_run, long_run, long_run, last];
        let mut data = 0_u64;
        let mut free = 64;
        for (code, length, sign) in fields {
            free -= length + 1;
            data |= (code << 1 | sign) << free;
        }
        let codes = |has_alternative| ShortCodes {
            escapes: EscapedLevel::Byte,
            has_alternative,
        };
        assert_eq!(read_short_block(&data.to_be_bytes(), codes(false)), Err(TOO_MANY));
        let block = read_short_block(&data.to_be_bytes(), codes(true)).unwrap();
        let at = |index: usize| block[usize::from(ZIGZAG[index])];
        assert_eq!([at(0), at(1), at(2), at(3)], [43, 43, 43, 3]);
    }

    #[test]
    fn uniform_quantization_keeps_odd_values() {
        let mut block = [0; 64];
        block[1] = 3;
        block[2] = -1;
        let mut odd = block;
        scale_uniform(&mut block, 4);
        scale_uniform(&mut odd, 5);
        assert_eq!((block[0], block[1], block[2]), (0, 27, -11));
        assert_eq!((odd[1], odd[2]), (35, -15));
    }

    #[test]
    fn mismatch_control_makes_the_sum_odd() {
        let mut block = [0; 64];
        control_mismatch(&mut block);
        assert_eq!(block[63], 1);
        control_mismatch(&mut block);
        assert_eq!(block[63], 1);
    }
}
