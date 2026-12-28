//! What only `WMV2` tells: settings next to the stream, and options of its predicted pictures.

use super::{
    super::header::Refusal,
    header::{BIT_RATE_BITS, Coding, FRAME_RATE_BITS, Header, Sequence},
    split::Part,
};
use crate::decoders::common::blocks::bits::BitReader;

/// A number up to two: `0`, `10` or `11`.
pub(super) fn read_ternary(bits: &mut BitReader<'_>) -> usize {
    if bits.flag() { 1 + usize::from(bits.flag()) } else { 0 }
}

/// Tools that the pictures of a stream may use.
#[derive(Debug, Clone, Copy)]
pub(super) struct Settings {
    has_quarters: bool,
    pub(super) is_smoothed: bool,
    has_splits: bool,
    has_spatial_pictures: bool,
    /// Macroblocks tell their neighbour with the best vector when these differ much.
    chooses_vectors: bool,
    has_codes_per_macroblock: bool,
    slices: usize,
}

impl Settings {
    /// `None` when they are too short.
    pub(super) fn parse(config: &[u8]) -> Option<Self> {
        let mut bits = BitReader::new(config);
        bits.skip(FRAME_RATE_BITS + BIT_RATE_BITS);
        let settings = Self {
            has_quarters: bits.flag(),
            is_smoothed: bits.flag(),
            has_splits: bits.flag(),
            has_spatial_pictures: bits.flag(),
            chooses_vectors: bits.flag(),
            has_codes_per_macroblock: bits.flag(),
            slices: bits.read(3) as usize,
        };
        (!bits.is_overread()).then_some(settings)
    }

    fn sequence(self, rows: usize) -> Result<Sequence, Refusal> {
        let slice_rows = rows.checked_div(self.slices).filter(|&rows| rows > 0);
        Ok(Sequence {
            slice_rows: slice_rows.ok_or(Refusal::Malformed("slices of a stream"))?,
            alternates_rounding: true,
            bit_rate: 0,
            has_codes_per_macroblock: self.has_codes_per_macroblock,
        })
    }
}

/// How blocks are divided for their transform.
#[derive(Debug, Clone, Copy)]
pub(super) enum Splits {
    All(Part),
    /// Each macroblock tells it, or that its blocks do.
    ByMacroblock,
    ByBlock,
}

#[derive(Debug)]
pub(super) struct Options {
    /// By macroblock.
    pub(super) skipped: Vec<bool>,
    /// Which set of codes the types of macroblocks have.
    pub(super) type_codes: usize,
    /// Vectors may point to quarters of a sample.
    pub(super) has_quarters: bool,
    pub(super) splits: Splits,
    pub(super) chooses_vectors: bool,
}

/// Which macroblocks are the same as in the past picture.
fn read_skipped(bits: &mut BitReader<'_>, (columns, rows): (usize, usize)) -> Vec<bool> {
    const EACH: u32 = 1;
    const BY_ROW: u32 = 2;
    const BY_COLUMN: u32 = 3;
    let mut skipped = vec![false; columns * rows];
    match bits.read(2) {
        EACH => skipped.fill_with(|| bits.flag()),
        BY_ROW => {
            for row in skipped.chunks_exact_mut(columns) {
                let is_whole = bits.flag();
                row.fill_with(|| is_whole || bits.flag());
            }
        }
        BY_COLUMN => {
            for column in 0..columns {
                let is_whole = bits.flag();
                for is_skipped in skipped[column..].iter_mut().step_by(columns) {
                    *is_skipped = is_whole || bits.flag();
                }
            }
        }
        _ => {}
    }
    skipped
}

/// The set of codes for the types of macroblocks, whose number depends on the quantizer.
fn read_type_codes(bits: &mut BitReader<'_>, quantizer: i32) -> usize {
    const FINE: i32 = 10;
    const MIDDLE: i32 = 20;
    const SETS: [[usize; 3]; 3] = [[0, 2, 1], [1, 0, 2], [2, 1, 0]];
    SETS[usize::from(quantizer > FINE) + usize::from(quantizer > MIDDLE)][read_ternary(bits)]
}

impl Options {
    fn read(bits: &mut BitReader<'_>, quantizer: i32, size: (usize, usize), settings: Settings) -> Self {
        Self {
            skipped: read_skipped(bits, size),
            type_codes: read_type_codes(bits, quantizer),
            has_quarters: settings.has_quarters && bits.flag(),
            splits: if !settings.has_splits {
                Splits::All(Part::Whole)
            } else if bits.flag() {
                Splits::All(Part::read(bits))
            } else {
                Splits::ByMacroblock
            },
            chooses_vectors: settings.chooses_vectors,
        }
    }
}

/// Reads the type of a picture and its quantizer.
fn read_kind(bits: &mut BitReader<'_>) -> (bool, i32) {
    const NUMBER_BITS: u32 = 7;
    let is_intra = !bits.flag();
    if is_intra {
        bits.skip(NUMBER_BITS);
    }
    (is_intra, bits.read(5) as i32)
}

pub(super) fn is_intra(data: &[u8]) -> bool {
    let (is_intra, quantizer) = read_kind(&mut BitReader::new(data));
    is_intra && quantizer != 0
}

/// Reads the header of a picture of `size` macroblocks. Only predicted ones have options.
pub(super) fn read_header(
    bits: &mut BitReader<'_>,
    settings: Settings,
    size: (usize, usize),
) -> Result<(Header, Sequence, Option<Options>), Refusal> {
    let (is_intra, quantizer) = read_kind(bits);
    if quantizer == 0 {
        return Err(Refusal::Malformed("quantizer of a picture"));
    }
    let options = if is_intra {
        if settings.has_spatial_pictures && bits.flag() {
            return Err(Refusal::Unsupported("intra pictures of the kind X8"));
        }
        None
    } else {
        Some(Options::read(bits, quantizer, size, settings))
    };
    let sequence = settings.sequence(size.1)?;
    let mut header = Header {
        is_intra,
        quantizer,
        luma: Coding::MidRate,
        chroma: Coding::MidRate,
        dc_codes: 0,
        vector_codes: 0,
        has_skipped: false,
        has_codes_per_macroblock: false,
    };
    header.read_codes(bits, sequence);
    Ok((header, sequence, options))
}
