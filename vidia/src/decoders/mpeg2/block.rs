//! Coefficients of blocks and their quantization.

use super::{header::Picture, tables};
use crate::decoders::common::blocks::{
    Block,
    bits::{BitReader, CodeTable},
    scan::{ALTERNATE_VERTICAL, ZIGZAG},
};

/// Most blocks of a macroblock, that is in 4:4:4.
pub(super) const BLOCKS: usize = 12;
const BLOCK_SIZE: usize = 64;
const TOO_MANY: &str = "number of coefficients";
const LARGEST_COEFFICIENT: i32 = 2047;
/// Marked by a level of zero in place of a run.
const END: u8 = 0;
const ESCAPE: u8 = 1;
const ESCAPE_CODE: tables::Code<(u8, u8)> = (0b1, 6, (ESCAPE, 0));

pub(super) struct BlockReader {
    codes: CodeTable<(u8, u8)>,
    intra_codes: CodeTable<(u8, u8)>,
    luma_sizes: CodeTable<u8>,
    chroma_sizes: CodeTable<u8>,
}

/// How the blocks of a macroblock are coded.
pub(super) struct Coding<'c> {
    pub(super) picture: &'c Picture,
    pub(super) is_mpeg1: bool,
    pub(super) scale: i32,
    pub(super) matrix: &'c [u8; 64],
}

impl BlockReader {
    pub(super) fn new() -> Self {
        Self {
            codes: CodeTable::new(
                tables::COEFFICIENTS
                    .into_iter()
                    .chain([(0b10, 2, (END, 0)), ESCAPE_CODE]),
            ),
            intra_codes: CodeTable::new(
                tables::INTRA_COEFFICIENTS
                    .into_iter()
                    .chain([(0b0110, 4, (END, 0)), ESCAPE_CODE]),
            ),
            luma_sizes: CodeTable::new(tables::LUMA_DC_SIZES),
            chroma_sizes: CodeTable::new(tables::CHROMA_DC_SIZES),
        }
    }

    fn read_dc(
        &self,
        bits: &mut BitReader<'_>,
        coding: &Coding<'_>,
        is_luma: bool,
        predictor: &mut i32,
    ) -> Result<(), &'static str> {
        let sizes = if is_luma { &self.luma_sizes } else { &self.chroma_sizes };
        let size = u32::from(sizes.read(bits).ok_or("size of a DC coefficient")?);
        if size > 0 {
            let value = bits.read(size) as i32;
            *predictor += if value >> (size - 1) == 0 {
                value - (1 << size) + 1
            } else {
                value
            };
        }
        let precision = 11 - coding.picture.dc_shift;
        if *predictor < 0 || *predictor >> precision != 0 {
            return Err("DC coefficient");
        }
        Ok(())
    }

    const fn intra_codes(&self, coding: &Coding<'_>) -> &CodeTable<(u8, u8)> {
        if coding.picture.other_intra_codes {
            &self.intra_codes
        } else {
            &self.codes
        }
    }

    pub(super) fn read_intra(
        &self,
        bits: &mut BitReader<'_>,
        coding: &Coding<'_>,
        is_luma: bool,
        predictor: &mut i32,
        block: &mut Block,
    ) -> Result<(), &'static str> {
        self.read_dc(bits, coding, is_luma, predictor)?;
        block[0] = *predictor << coding.picture.dc_shift;
        read_coefficients(bits, self.intra_codes(coding), coding, 1, block, |level, weight| {
            2 * level * weight
        })
    }

    pub(super) fn read_inter(
        &self,
        bits: &mut BitReader<'_>,
        coding: &Coding<'_>,
        block: &mut Block,
    ) -> Result<(), &'static str> {
        let weigh = |level: i32, weight: i32| (2 * level + level.signum()) * weight;
        // the first coefficient cannot be the end, so a level of one has a shorter code there
        let start = bits.peek(1) as usize;
        if start == 1 {
            let level = if bits.read(2) & 1 == 0 { 1 } else { -1 };
            block[0] = scale(weigh(level, i32::from(coding.matrix[0])), coding);
        }
        read_coefficients(bits, &self.codes, coding, start, block, weigh)
    }

    /// Reads a block, of an intra macroblock when it has a `predictor`, only to see whether it is valid.
    pub(super) fn skip(
        &self,
        bits: &mut BitReader<'_>,
        coding: &Coding<'_>,
        is_luma: bool,
        predictor: Option<&mut i32>,
    ) -> Result<(), &'static str> {
        let (codes, start) = if let Some(predictor) = predictor {
            self.read_dc(bits, coding, is_luma, predictor)?;
            (self.intra_codes(coding), 1)
        } else {
            let start = bits.peek(1);
            bits.skip(2 * start);
            (&self.codes, start as usize)
        };
        let mut index = start;
        while let Some((run, _)) = next_coefficient(bits, codes, coding.is_mpeg1)? {
            index += run + 1;
            if index > BLOCK_SIZE {
                return Err(TOO_MANY);
            }
        }
        Ok(())
    }
}

#[inline]
fn scale(weighted: i32, coding: &Coding<'_>) -> i32 {
    let value = weighted * coding.scale / 32;
    let value = if coding.is_mpeg1 && value % 2 == 0 {
        value - value.signum()
    } else {
        value
    };
    value.clamp(-LARGEST_COEFFICIENT - 1, LARGEST_COEFFICIENT)
}

fn read_escaped(bits: &mut BitReader<'_>, is_mpeg1: bool) -> Result<(usize, i32), &'static str> {
    let run = bits.read(6) as usize;
    let level = if is_mpeg1 {
        match (bits.read(8) as u8).cast_signed() {
            0 => bits.read(8) as i32,
            i8::MIN => bits.read(8) as i32 - 256,
            level => i32::from(level),
        }
    } else {
        (bits.read(12) << 20) as i32 >> 20
    };
    if level == 0 || level < -LARGEST_COEFFICIENT {
        return Err("escaped coefficient");
    }
    Ok((run, level))
}

/// The zeros before a coefficient and its level, `None` at the end of the block.
#[inline]
fn next_coefficient(
    bits: &mut BitReader<'_>,
    codes: &CodeTable<(u8, u8)>,
    is_mpeg1: bool,
) -> Result<Option<(usize, i32)>, &'static str> {
    let window = bits.window();
    let ((run, level), length) = codes.find(window).ok_or("code of a coefficient")?;
    if level == 0 {
        bits.skip(length);
        return if run == END {
            Ok(None)
        } else {
            read_escaped(bits, is_mpeg1).map(Some)
        };
    }
    bits.skip(length + 1);
    let sign = -((window << length >> 63) as i32);
    Ok(Some((usize::from(run), (i32::from(level) ^ sign) - sign)))
}

#[inline]
fn read_coefficients(
    bits: &mut BitReader<'_>,
    codes: &CodeTable<(u8, u8)>,
    coding: &Coding<'_>,
    start: usize,
    block: &mut Block,
    weigh: impl Fn(i32, i32) -> i32,
) -> Result<(), &'static str> {
    let scan = if coding.picture.alternate_scan {
        &ALTERNATE_VERTICAL
    } else {
        &ZIGZAG
    };
    let mut index = start;
    // of the sum of all coefficients
    let mut parity = block[0];
    while let Some((run, level)) = next_coefficient(bits, codes, coding.is_mpeg1)? {
        index += run;
        let Some(&place) = scan.get(index) else {
            return Err(TOO_MANY);
        };
        let place = usize::from(place) % block.len();
        let value = scale(weigh(level, i32::from(coding.matrix[place])), coding);
        block[place] = value;
        parity ^= value;
        index += 1;
    }
    if !coding.is_mpeg1 && parity & 1 == 0 {
        block[63] ^= 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mpeg1_escapes_have_two_lengths() {
        // run 3 and level -100, then run 0 and level 200
        let mut bits = BitReader::new(&[0b0000_1110, 0b0111_0000, 0, 0b0000_1100, 0b1000_0000]);
        assert_eq!(read_escaped(&mut bits, true), Ok((3, -100)));
        assert_eq!(read_escaped(&mut bits, true), Ok((0, 200)));
    }
}
