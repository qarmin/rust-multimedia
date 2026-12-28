//! Headers of pictures.

use super::{
    super::header::Refusal,
    Version,
    options::{self, read_ternary},
};
use crate::decoders::common::blocks::bits::BitReader;

/// Added to the number of slices of a picture.
const SLICES_OFFSET: usize = 22;
const START_CODE: u32 = 0x0100;
/// Settings at the end of an intra picture: frame rate and bit rate.
pub(super) const FRAME_RATE_BITS: u32 = 5;
pub(super) const BIT_RATE_BITS: u32 = 11;
const RATES_BITS: u32 = FRAME_RATE_BITS + BIT_RATE_BITS;

/// Sets of codes for the coefficients, by the content they are made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Coding {
    LowMotion,
    HighMotion,
    MidRate,
}

impl Coding {
    pub(super) fn read(bits: &mut BitReader<'_>) -> Self {
        [Self::LowMotion, Self::HighMotion, Self::MidRate][read_ternary(bits)]
    }
}

/// What later pictures take over from the last intra picture.
#[derive(Debug, Clone, Copy)]
pub(super) struct Sequence {
    /// Rows of macroblocks in a slice.
    pub(super) slice_rows: usize,
    /// Every other predicted picture rounds down.
    pub(super) alternates_rounding: bool,
    /// In thousands of bits in a second, for `WMV1` only.
    pub(super) bit_rate: u32,
    /// Pictures may let their macroblocks choose the codes for coefficients.
    pub(super) has_codes_per_macroblock: bool,
}

impl Sequence {
    /// Whether intra macroblocks of `WMV1` in predicted pictures are predicted from any samples around them.
    pub(super) const fn predicts_from_samples(self, version: Version, (width, height): (u32, u32)) -> bool {
        const SMALL_PICTURE: u64 = 320 * 240;
        const LOW_RATE: u32 = 128;
        let is_small = (width as u64) * (height as u64) < SMALL_PICTURE;
        matches!(version, Version::Wmv1) && is_small && self.bit_rate <= LOW_RATE
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Header {
    pub(super) is_intra: bool,
    pub(super) quantizer: i32,
    /// For luma of intra macroblocks.
    pub(super) luma: Coding,
    pub(super) chroma: Coding,
    /// Which of two sets of codes the DC coefficients and the vectors have.
    pub(super) dc_codes: usize,
    pub(super) vector_codes: usize,
    pub(super) has_skipped: bool,
    /// Each macroblock tells the codes of its coefficients.
    pub(super) has_codes_per_macroblock: bool,
}

impl Header {
    /// `sequence` is that of the last picture.
    pub(super) fn parse(
        bits: &mut BitReader<'_>,
        version: Version,
        rows: usize,
        sequence: Option<Sequence>,
    ) -> Result<(Self, Sequence), Refusal> {
        const PREDICTED: u32 = 1;
        if version == Version::One {
            if bits.read(16) != 0 || bits.read(16) != START_CODE {
                return Err(Refusal::Malformed("start code of a picture"));
            }
            // number of the picture
            bits.skip(5);
        }
        let kind = bits.read(2);
        if kind > PREDICTED {
            return Err(Refusal::Malformed("type of a picture"));
        }
        let mut header = Self {
            is_intra: kind != PREDICTED,
            quantizer: bits.read(5) as i32,
            luma: Coding::MidRate,
            chroma: Coding::MidRate,
            dc_codes: 0,
            vector_codes: 0,
            has_skipped: true,
            has_codes_per_macroblock: false,
        };
        if header.quantizer == 0 {
            return Err(Refusal::Malformed("quantizer of a picture"));
        }
        let sequence = if header.is_intra {
            let slices = bits.read(5) as usize;
            let slice_rows = if version == Version::One {
                slices
            } else {
                rows.checked_div(slices.saturating_sub(SLICES_OFFSET)).unwrap_or(0)
            };
            if slice_rows == 0 || slice_rows > rows {
                return Err(Refusal::Malformed("slices of a picture"));
            }
            let mut sequence = Sequence {
                slice_rows,
                alternates_rounding: false,
                bit_rate: 0,
                has_codes_per_macroblock: false,
            };
            if version == Version::Wmv1 {
                const LOW_RATE: u32 = 50;
                bits.skip(FRAME_RATE_BITS);
                sequence.bit_rate = bits.read(BIT_RATE_BITS);
                sequence.alternates_rounding = bits.flag();
                sequence.has_codes_per_macroblock = sequence.bit_rate > LOW_RATE;
            }
            sequence
        } else {
            if version != Version::One {
                header.has_skipped = bits.flag();
            }
            sequence.ok_or(Refusal::Malformed("picture without the one it is predicted from"))?
        };
        if version >= Version::Three {
            header.read_codes(bits, sequence);
        }
        Ok((header, sequence))
    }

    /// Reads which codes the coefficients and vectors have.
    pub(super) fn read_codes(&mut self, bits: &mut BitReader<'_>, sequence: Sequence) {
        self.has_codes_per_macroblock = sequence.has_codes_per_macroblock && bits.flag();
        if !self.has_codes_per_macroblock {
            self.chroma = Coding::read(bits);
            self.luma = if self.is_intra { Coding::read(bits) } else { self.chroma };
        }
        self.dc_codes = usize::from(bits.flag());
        if !self.is_intra {
            self.vector_codes = usize::from(bits.flag());
        }
    }
}

/// Reads whether rounding alternates, behind the last macroblock of an intra picture.
pub(super) fn alternates_rounding(bits: &mut BitReader<'_>, version: Version) -> bool {
    let has_flag = version == Version::Three && bits.remaining() > RATES_BITS as usize;
    if has_flag {
        bits.skip(RATES_BITS);
    }
    has_flag && bits.flag()
}

pub(super) fn is_intra(data: &[u8], version: Version) -> bool {
    if version == Version::Wmv2 {
        return options::is_intra(data);
    }
    let header = Header::parse(&mut BitReader::new(data), version, usize::MAX, None);
    header.is_ok_and(|(header, _)| header.is_intra)
}
