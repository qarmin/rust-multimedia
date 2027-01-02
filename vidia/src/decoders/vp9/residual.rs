//! Reading and scaling of coefficients, VP9 bitstream specification, sections 6.4.24 to 6.4.26.

#![expect(
    clippy::inline_always,
    reason = "code outside of a function with AVX2 has to be a part of it to be compiled for it"
)]

use super::{
    adaptation::Counts,
    block::{BlockInfo, Mode, TransformSize},
    probability_tables::PARETO,
    scan_tables::{
        COL_SCAN_4X4, COL_SCAN_8X8, COL_SCAN_16X16, DEFAULT_SCAN_4X4, DEFAULT_SCAN_8X8, DEFAULT_SCAN_16X16,
        DEFAULT_SCAN_32X32, ROW_SCAN_4X4, ROW_SCAN_8X8, ROW_SCAN_16X16,
    },
};
use crate::decoders::common::{
    bool_decoder::{BoolDecoder, Decisions},
    with_avx2,
};

/// Coefficients of the largest transform.
pub(super) const MAX_COEFFICIENTS: usize = 1024;
const BANDS_4X4: [u8; 16] = [0, 1, 1, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 5, 5, 5];
/// The first bands of larger transforms, all others are in the last one.
const BANDS_LARGE: [u8; 21] = [0, 1, 1, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4];
const LAST_BAND: usize = 5;

/// Which of the two transforms is used on rows and on columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TransformType {
    /// Cosine on both.
    Cosine,
    /// Cosine on rows and sine on columns.
    SineColumns,
    /// Sine on rows and cosine on columns.
    SineRows,
    /// Sine on both.
    Sine,
}

impl TransformType {
    const fn of_mode(mode: Mode) -> Self {
        match mode {
            Mode::Vertical | Mode::D117 | Mode::D63 => Self::SineColumns,
            Mode::Horizontal | Mode::D153 | Mode::D207 => Self::SineRows,
            Mode::D135 | Mode::TrueMotion => Self::Sine,
            _ => Self::Cosine,
        }
    }

    /// Of a luma block, whose `index` counts the transforms in it.
    pub(super) fn of_luma(info: &BlockInfo, index: usize, is_lossless: bool) -> Self {
        match info.transform {
            _ if is_lossless || info.is_inter() => Self::Cosine,
            TransformSize::T32x32 => Self::Cosine,
            TransformSize::T4x4 if info.size.is_below_8x8() => Self::of_mode(info.intra_modes[index]),
            _ => Self::of_mode(info.mode),
        }
    }
}

/// Order of the coefficients, each with the two neighbours before it that give its context.
struct Order<const N: usize> {
    scan: [u16; N],
    neighbours: [[u16; 2]; N],
}

/// Entropy falls faster along one direction in scans by column and by row, so their contexts look along it only.
const fn order<const N: usize>(scan: [u16; N], kind: TransformType) -> Order<N> {
    let side = N.isqrt();
    let mut neighbours = [[0; 2]; N];
    let mut index = 1;
    while index < N {
        let place = scan[index] as usize;
        let (above, left) = (place.wrapping_sub(side) as u16, place.wrapping_sub(1) as u16);
        neighbours[index] = match (place >= side, !place.is_multiple_of(side)) {
            (true, true) => match kind {
                TransformType::SineRows => [above, above],
                TransformType::SineColumns => [left, left],
                TransformType::Cosine | TransformType::Sine => [above, left],
            },
            (true, false) => [above, above],
            (false, _) => [left, left],
        };
        index += 1;
    }
    Order { scan, neighbours }
}

static ORDERS_4X4: [Order<16>; 3] = [
    order(DEFAULT_SCAN_4X4, TransformType::Cosine),
    order(ROW_SCAN_4X4, TransformType::SineColumns),
    order(COL_SCAN_4X4, TransformType::SineRows),
];
static ORDERS_8X8: [Order<64>; 3] = [
    order(DEFAULT_SCAN_8X8, TransformType::Cosine),
    order(ROW_SCAN_8X8, TransformType::SineColumns),
    order(COL_SCAN_8X8, TransformType::SineRows),
];
static ORDERS_16X16: [Order<256>; 3] = [
    order(DEFAULT_SCAN_16X16, TransformType::Cosine),
    order(ROW_SCAN_16X16, TransformType::SineColumns),
    order(COL_SCAN_16X16, TransformType::SineRows),
];
static ORDER_32X32: Order<1024> = order(DEFAULT_SCAN_32X32, TransformType::Cosine);

/// Scan, neighbours and bands.
type Path = (&'static [u16], &'static [[u16; 2]], &'static [u8]);

fn path(size: TransformSize, kind: TransformType) -> Path {
    let index = match kind {
        TransformType::Cosine | TransformType::Sine => 0,
        TransformType::SineColumns => 1,
        TransformType::SineRows => 2,
    };
    fn parts<const N: usize>(order: &'static Order<N>, bands: &'static [u8]) -> Path {
        (&order.scan, &order.neighbours, bands)
    }
    match size {
        TransformSize::T4x4 => parts(&ORDERS_4X4[index], &BANDS_4X4),
        TransformSize::T8x8 => parts(&ORDERS_8X8[index], &BANDS_LARGE),
        TransformSize::T16x16 => parts(&ORDERS_16X16[index], &BANDS_LARGE),
        TransformSize::T32x32 => parts(&ORDER_32X32, &BANDS_LARGE),
    }
}

/// Probabilities of the values above one, by the probability of one.
static TAILS: [[u8; 8]; 256] = tails();

const fn tails() -> [[u8; 8]; 256] {
    let mut tails = [[0; 8]; 256];
    let mut probability = 1;
    while probability < tails.len() {
        let row = (probability - 1) / 2;
        let mut node = 0;
        while node < 8 {
            tails[probability][node] = if probability % 2 == 1 {
                PARETO[row][node]
            } else {
                PARETO[row][node].midpoint(PARETO[row + 1][node])
            };
            node += 1;
        }
        probability += 1;
    }
    tails
}

/// Ranges of values: the smallest one and the probabilities of the bits added to it.
const CATEGORIES: [(i32, &[u8]); 6] = [
    (5, &[159]),
    (7, &[165, 145]),
    (11, &[173, 148, 140]),
    (19, &[176, 155, 140, 135]),
    (35, &[180, 157, 141, 134, 130]),
    (
        67,
        &[254, 254, 254, 252, 249, 243, 230, 196, 177, 153, 140, 133, 130, 129],
    ),
];
/// Of each further bit that deeper samples add in front of the last range.
const HIGH_BIT: u8 = 255;

/// A value above one and its class in the contexts of later coefficients.
#[inline(always)]
fn read_large(bits: &mut impl Decisions, tail: [u8; 8], high_bits: u32) -> (i32, u8) {
    if !bits.bool(tail[0]) {
        return if bits.bool(tail[1]) {
            (3 + i32::from(bits.bool(tail[2])), 3)
        } else {
            (2, 2)
        };
    }
    let category = if !bits.bool(tail[3]) {
        usize::from(bits.bool(tail[4]))
    } else if !bits.bool(tail[5]) {
        2 + usize::from(bits.bool(tail[6]))
    } else {
        4 + usize::from(bits.bool(tail[7]))
    };
    let (base, probabilities) = CATEGORIES[category];
    let high_bits = if category == CATEGORIES.len() - 1 { high_bits } else { 0 };
    let high = (0..high_bits).map(|_| HIGH_BIT);
    let offset = high
        .chain(probabilities.iter().copied())
        .fold(0, |value, probability| value << 1 | i32::from(bits.bool(probability)));
    (base + offset, if category < 2 { 4 } else { 5 })
}

/// The part of a transform that has coefficients other than zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Extent {
    /// Coefficients read, zeros included.
    pub(super) count: usize,
    pub(super) rows: usize,
    pub(super) columns: usize,
    /// Sum of the magnitudes of the coefficients.
    pub(super) magnitudes: u32,
}

impl Extent {
    #[inline]
    pub(super) fn include(&mut self, row: usize, column: usize, coefficient: i32) {
        self.rows = self.rows.max(row + 1);
        self.columns = self.columns.max(column + 1);
        self.magnitudes = self.magnitudes.saturating_add(coefficient.unsigned_abs());
    }
}

/// Which coefficients are read and how they are scaled.
#[derive(Clone, Copy)]
pub(super) struct Target {
    pub(super) size: TransformSize,
    pub(super) kind: TransformType,
    pub(super) is_chroma: bool,
    pub(super) is_inter: bool,
    /// Of the first coefficient and of all others.
    pub(super) quantizers: [i32; 2],
    pub(super) bit_depth: u8,
}

/// By band and context.
pub(super) type BlockProbabilities = [[[u8; 3]; 6]; 6];

#[inline(always)]
fn read(
    coefficients: &mut Coefficients,
    bits: &mut BoolDecoder<'_>,
    probabilities: &BlockProbabilities,
    counts: &mut Counts,
    target: &Target,
    context: usize,
) -> Extent {
    // a copy can stay in registers
    let mut copy = bits.clone();
    let extent = coefficients.read_portable(&mut copy, probabilities, counts, target, context);
    *bits = copy;
    extent
}

/// Coefficients column by column. All are zero between transforms.
pub(super) struct Coefficients {
    pub(super) values: Box<[i32; MAX_COEFFICIENTS]>,
    /// Classes of the values read so far.
    classes: Box<[u8; MAX_COEFFICIENTS]>,
}

impl Default for Coefficients {
    fn default() -> Self {
        Self {
            values: Box::new([0; MAX_COEFFICIENTS]),
            classes: Box::new([0; MAX_COEFFICIENTS]),
        }
    }
}

impl Coefficients {
    pub(super) fn read(
        &mut self,
        bits: &mut BoolDecoder<'_>,
        probabilities: &BlockProbabilities,
        counts: &mut Counts,
        target: &Target,
        context: usize,
    ) -> Extent {
        let coefficients = self;
        with_avx2!(
            read(
                coefficients: &mut Coefficients,
                bits: &mut BoolDecoder<'_>,
                probabilities: &BlockProbabilities,
                counts: &mut Counts,
                target: &Target,
                context: usize,
            ) -> Extent
        )
    }

    #[inline(always)]
    pub(super) fn read_portable(
        &mut self,
        bits: &mut impl Decisions,
        probabilities: &BlockProbabilities,
        counts: &mut Counts,
        target: &Target,
        mut context: usize,
    ) -> Extent {
        let (scan, neighbours, bands) = path(target.size, target.kind);
        let (size, plane, prediction) = (
            target.size as usize,
            usize::from(target.is_chroma),
            usize::from(target.is_inter),
        );
        let tokens = &mut counts.tokens[size][plane][prediction];
        let more = &mut counts.more_coefficients[size][plane][prediction];
        let side_log2 = 2 + size;
        let halved = u32::from(target.size == TransformSize::T32x32);
        let high_bits = u32::from(target.bit_depth) - 8;
        let [dc_quantizer, ac_quantizer] = target.quantizers;
        let mut quantizer = dc_quantizer;
        let mut extent = Extent::default();
        let mut follows_zero = false;
        for (index, (&place, near)) in scan.iter().zip(neighbours).enumerate() {
            let place = usize::from(place);
            if index > 0 {
                let [first, second] = near.map(|near| self.classes[usize::from(near)]);
                context = usize::from((1 + first + second) >> 1);
            }
            let band = bands.get(index).map_or(LAST_BAND, |&band| usize::from(band));
            let [more_probability, not_zero, not_one] = probabilities[band][context];
            if !follows_zero {
                let has_more = bits.bool(more_probability);
                more[band][context][usize::from(has_more)] += 1;
                if !has_more {
                    break;
                }
            }
            extent.count = index + 1;
            follows_zero = !bits.bool(not_zero);
            if follows_zero {
                tokens[band][context][0] += 1;
                self.classes[place] = 0;
            } else {
                let (value, class) = if bits.bool(not_one) {
                    tokens[band][context][2] += 1;
                    read_large(bits, TAILS[usize::from(not_one)], high_bits)
                } else {
                    tokens[band][context][1] += 1;
                    (1, 1)
                };
                self.classes[place] = class;
                let scaled = value.wrapping_mul(quantizer) >> halved;
                let (row, column) = (place >> side_log2, place & ((1 << side_log2) - 1));
                self.values[column << side_log2 | row] = if bits.flag() { -scaled } else { scaled };
                extent.include(row, column, scaled);
            }
            quantizer = ac_quantizer;
        }
        extent
    }

    /// Makes room for the next transform without using this one.
    pub(super) fn discard(&mut self, size: TransformSize, extent: Extent) {
        self.values[..4 * size.units() * extent.columns].fill(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neighbours_come_before_their_coefficient() {
        for size in TransformSize::ALL {
            for kind in [
                TransformType::Cosine,
                TransformType::SineColumns,
                TransformType::SineRows,
            ] {
                let (scan, neighbours, _) = path(size, kind);
                let mut is_read = vec![false; scan.len()];
                for (index, (&place, near)) in scan.iter().zip(neighbours).enumerate() {
                    assert!(index == 0 || near.iter().all(|&near| is_read[usize::from(near)]));
                    is_read[usize::from(place)] = true;
                }
            }
        }
    }

    #[test]
    fn tails_between_rows_of_the_table_are_averages() {
        assert_eq!(TAILS[1], PARETO[0]);
        assert_eq!(TAILS[2][0], 6);
        assert_eq!(TAILS[255], PARETO[127]);
    }
}
