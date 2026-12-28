//! The syntax of the coefficients of a transform block (section 5.11.39 of the specification). Contexts follow rav1d.

use std::sync::LazyLock;

use super::{
    cdf::CdfContext,
    shape::Shape,
    symbols::Sink,
    tables::SCANS,
    transform::{Kind, TransformType},
};

/// What is remembered of a block without coefficients.
pub const NO_LEVELS: u8 = 0x40;
const LEVEL_MASK: u8 = 0x3f;
pub const MAX_COEFFICIENTS: usize = 32 * 32;
const MAX_CODED_HEIGHT: usize = 32;
/// Coefficients with two more columns, in which the contexts look for larger ones.
pub const PADDED: usize = MAX_COEFFICIENTS + 2 * MAX_CODED_HEIGHT + 2;
/// Levels from here on have a part in a code of variable length.
pub const LARGE: i32 = 15;
const TOKEN_STEP: i32 = 3;
const MAX_CLASS: u8 = 3;

/// By the row and the column of a coefficient, for squares, wide and tall blocks.
const LOW_OFFSETS: [[[u8; 5]; 5]; 3] = [
    [
        [0, 1, 6, 6, 21],
        [1, 6, 6, 21, 21],
        [6, 6, 21, 21, 21],
        [6, 21, 21, 21, 21],
        [21, 21, 21, 21, 21],
    ],
    [
        [0, 16, 6, 6, 21],
        [16, 16, 6, 21, 21],
        [16, 16, 21, 21, 21],
        [16, 16, 21, 21, 21],
        [16, 16, 21, 21, 21],
    ],
    [
        [0, 11, 11, 11, 11],
        [11, 11, 11, 11, 11],
        [6, 6, 21, 21, 21],
        [6, 21, 21, 21, 21],
        [21, 21, 21, 21, 21],
    ],
];
const LUMA_SKIP: [[u8; 5]; 5] = [
    [1, 2, 2, 2, 3],
    [2, 4, 4, 4, 5],
    [2, 4, 4, 4, 5],
    [2, 4, 4, 4, 5],
    [3, 5, 5, 5, 6],
];

/// What decides about the probabilities of a transform block besides its levels.
#[derive(Clone, Copy)]
pub struct Block {
    pub shape: Shape,
    pub is_chroma: bool,
    pub is_inter: bool,
    /// The intra mode of the luma, which the type of the transform is coded by.
    pub mode: u8,
    /// Contexts of there being no coefficients and of the sign of the first one.
    pub skip_context: u8,
    pub sign_context: u8,
}

impl Block {
    pub fn scan(self) -> &'static [u16] {
        let class = |side: u8| usize::from(side.min(MAX_CLASS));
        SCANS[class(self.shape.across)][class(self.shape.down)]
    }

    /// Logarithm of a sixteenth of the number of coefficients.
    pub fn size_index(self) -> usize {
        usize::from(self.shape.across.min(MAX_CLASS) + self.shape.down.min(MAX_CLASS))
    }

    pub fn large_class(self) -> usize {
        self.shape.class().min(usize::from(MAX_CLASS))
    }

    /// The context of the last level by its place in the scan.
    pub fn end_context(self, last: usize) -> usize {
        let count = 1 << self.size_index();
        match last {
            0 => 0,
            _ => 1 + usize::from(last > 2 * count) + usize::from(last > 4 * count),
        }
    }

    /// Whether the type of the transform is coded, given that there are coefficients.
    pub fn codes_type(self) -> bool {
        !self.is_chroma && self.shape.larger() < if self.is_inter { 4 } else { 3 }
    }
}

/// The place in the scan of every coefficient.
pub fn places(shape: Shape) -> &'static [u16] {
    type Places = [[Vec<u16>; SCANS.len()]; SCANS.len()];
    static PLACES: LazyLock<Places> = LazyLock::new(|| {
        SCANS.map(|scans| {
            scans.map(|scan| {
                let mut places = vec![0; scan.len()];
                for (index, &place) in scan.iter().enumerate() {
                    places[usize::from(place)] = index as u16;
                }
                places
            })
        })
    });
    let class = |side: u8| usize::from(side.min(MAX_CLASS));
    &PLACES[class(shape.across)][class(shape.down)]
}

/// Contexts of the levels by those of the later coefficients in the scan. Those are kept as six bits of the level up to fifteen and two bits
/// of the level up to three.
#[derive(Clone, Copy)]
pub struct Neighbourhood {
    offsets: &'static [[u8; 5]; 5],
    height: usize,
    shift: u32,
}

impl Neighbourhood {
    pub fn new(shape: Shape) -> Self {
        let kind = match shape.across.cmp(&shape.down) {
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
            std::cmp::Ordering::Less => 2,
        };
        let height = shape.coded().1;
        Self {
            offsets: &LOW_OFFSETS[kind],
            height,
            shift: height.trailing_zeros(),
        }
    }

    const fn position(self, place: usize) -> (usize, usize) {
        (place >> self.shift, place & (self.height - 1))
    }

    /// The contexts of the level up to three and of its larger part.
    #[inline]
    pub fn contexts(self, levels: &[u8; PADDED], place: usize) -> (usize, usize) {
        let at = |offset: usize| u32::from(levels[(place + offset).min(PADDED - 1)]);
        let (x, y) = self.position(place);
        let near = at(1) + at(self.height) + at(self.height + 1);
        let sum = near + at(2) + at(2 * self.height);
        let low = if place == 0 {
            0
        } else {
            usize::from(self.offsets[y.min(4)][x.min(4)]) + if sum > 512 { 4 } else { ((sum + 64) >> 7) as usize }
        };
        let near = near & u32::from(LEVEL_MASK);
        let large = if near > 12 { 6 } else { ((near + 1) >> 1) as usize };
        (low, large + Self::base(x, y, place))
    }

    const fn base(x: usize, y: usize, place: usize) -> usize {
        if place == 0 {
            0
        } else if x | y > 1 {
            14
        } else {
            7
        }
    }

    /// The context of the larger part of the last level.
    pub const fn end_large(self, place: usize) -> usize {
        let (x, y) = self.position(place);
        Self::base(x, y, place)
    }
}

/// How a level is kept for the contexts of others.
#[inline]
pub fn kept(magnitude: i32) -> u8 {
    (magnitude.min(LARGE) + (magnitude.min(TOKEN_STEP) << 6)) as u8
}

/// The number of the group of places in which the last level is.
pub const fn end_group(last: usize) -> usize {
    if last < 2 { last } else { last.ilog2() as usize + 1 }
}

/// Contexts of a transform block from what is remembered of those above and to the left. `is_whole` tells that the transform is as large as
/// its block.
pub fn edge_contexts(above: &[u8], left: &[u8], is_chroma: bool, is_whole: bool) -> (u8, u8) {
    let skip = if is_chroma {
        let is_busy = |edge: &[u8]| u8::from(edge.iter().any(|&kept| kept != NO_LEVELS));
        7 + 3 * u8::from(!is_whole) + is_busy(above) + is_busy(left)
    } else if is_whole {
        0
    } else {
        let level = |edge: &[u8]| usize::from((edge.iter().fold(0, |all, &kept| all | kept) & LEVEL_MASK).min(4));
        LUMA_SKIP[level(above)][level(left)]
    };
    let signs: i32 = above.iter().chain(left).map(|&kept| i32::from(kept >> 6) - 1).sum();
    let sign = match signs.signum() {
        0 => 0,
        -1 => 1,
        _ => 2,
    };
    (skip, sign)
}

/// What is remembered of a block with coefficients.
pub fn remembered(levels: &[i16]) -> u8 {
    let sum: u32 = levels.iter().map(|&level| u32::from(level.unsigned_abs())).sum();
    let sign = match levels.first().map_or(0, |first| first.signum()) {
        0 => NO_LEVELS,
        -1 => 0,
        _ => 2 * NO_LEVELS,
    };
    sum.min(u32::from(LEVEL_MASK)) as u8 | sign
}

/// Writes the part of a level above three.
fn write_large(sink: &mut impl Sink, cdf: &mut [u16; 4], magnitude: i32) {
    let mut rest = magnitude.min(LARGE) - TOKEN_STEP;
    for _ in 0..4 {
        sink.symbol(cdf, 3, rest.min(TOKEN_STEP) as usize);
        if rest < TOKEN_STEP {
            break;
        }
        rest -= TOKEN_STEP;
    }
}

/// Exponential Golomb code of a level above fourteen.
fn write_rest(sink: &mut impl Sink, magnitude: i32) {
    let value = (magnitude - LARGE + 1) as u32;
    let bits = value.ilog2();
    sink.raw(0, bits);
    sink.raw(value, bits + 1);
}

/// The place of a type of transform among those that a block can have, and the last place.
pub fn type_symbol(block: Block, kind: TransformType) -> (usize, usize) {
    use Kind::{Adst, Dct, Flipped, Identity};
    let types: &[Option<TransformType>] = if block.is_inter {
        const {
            &[
                Some(TransformType(Identity, Identity)),
                None,
                None,
                None,
                None,
                None,
                None,
                Some(TransformType(Dct, Dct)),
                Some(TransformType(Adst, Dct)),
                Some(TransformType(Dct, Adst)),
                Some(TransformType(Flipped, Dct)),
                Some(TransformType(Dct, Flipped)),
                Some(TransformType(Adst, Adst)),
                Some(TransformType(Flipped, Flipped)),
                Some(TransformType(Adst, Flipped)),
                Some(TransformType(Flipped, Adst)),
            ]
        }
    } else {
        const {
            &[
                Some(TransformType(Identity, Identity)),
                Some(TransformType(Dct, Dct)),
                None,
                None,
                Some(TransformType(Adst, Adst)),
                Some(TransformType(Adst, Dct)),
                Some(TransformType(Dct, Adst)),
            ]
        }
    };
    let place = types.iter().position(|&known| known == Some(kind)).unwrap_or(1);
    // blocks with a side of sixteen samples leave out types of one dimension, which are never used here
    let is_medium = block.shape.smaller() == 2;
    match (block.is_inter, is_medium) {
        (false, true) => (if place > 3 { place - 2 } else { place }, 4),
        (false, false) => (place, 6),
        (true, true) => (if place > 6 { place - 4 } else { place }, 11),
        (true, false) => (place, 15),
    }
}

pub fn write_type(sink: &mut impl Sink, cdf: &mut CdfContext, block: Block, kind: TransformType) {
    let smaller = usize::from(block.shape.smaller());
    let mode = usize::from(block.mode);
    if block.is_inter && block.shape.larger() == 3 {
        sink.flag(&mut cdf.m.txtp_inter3[smaller], kind == TransformType::DCT);
        return;
    }
    let (place, last) = type_symbol(block, kind);
    let cdf: &mut [u16] = match (block.is_inter, smaller == 2) {
        (false, true) => &mut cdf.m.txtp_intra2[smaller][mode],
        (false, false) => &mut cdf.m.txtp_intra1[smaller][mode],
        (true, true) => &mut cdf.m.txtp_inter2,
        (true, false) => &mut cdf.m.txtp_inter1[smaller],
    };
    sink.symbol(cdf, last, place);
}

fn end_cdf(cdf: &mut CdfContext, size: usize, chroma: usize) -> &mut [u16] {
    let cdf = &mut cdf.coef;
    match size {
        0 => &mut cdf.eob_bin_16[chroma][0],
        1 => &mut cdf.eob_bin_32[chroma][0],
        2 => &mut cdf.eob_bin_64[chroma][0],
        3 => &mut cdf.eob_bin_128[chroma][0],
        4 => &mut cdf.eob_bin_256[chroma][0],
        5 => &mut cdf.eob_bin_512[chroma],
        _ => &mut cdf.eob_bin_1024[chroma],
    }
}

/// Writes which place in the scan is the last one with a level.
pub fn write_end(sink: &mut impl Sink, cdf: &mut CdfContext, block: Block, last: usize) {
    let (size, chroma) = (block.size_index(), usize::from(block.is_chroma));
    let group = end_group(last);
    sink.symbol(end_cdf(cdf, size, chroma), size + 4, group);
    if group > 1 {
        let bits = group as u32 - 2;
        let high = (last >> bits) & 1 != 0;
        sink.flag(&mut cdf.coef.eob_hi_bit[block.shape.class()][chroma][group], high);
        sink.raw(last as u32 & ((1 << bits) - 1), bits);
    }
}

/// Writes a transform block; `levels` are in the order of the scan up to the last one that is not zero.
pub fn write_block(sink: &mut impl Sink, cdf: &mut CdfContext, block: Block, kind: TransformType, levels: &[i16]) {
    let (class, chroma) = (block.shape.class(), usize::from(block.is_chroma));
    let skip = &mut cdf.coef.skip[class][usize::from(block.skip_context)];
    sink.flag(skip, levels.is_empty());
    let Some(last) = levels.len().checked_sub(1) else {
        return;
    };
    if block.codes_type() {
        write_type(sink, cdf, block, kind);
    }
    write_end(sink, cdf, block, last);
    let scan = block.scan();
    let near = Neighbourhood::new(block.shape);
    let mut known = [0_u8; PADDED];
    let cdf = &mut cdf.coef;
    let large_cdfs = &mut cdf.br_tok[block.large_class()][chroma];
    for (index, &level) in levels.iter().enumerate().rev() {
        let place = usize::from(scan[index]);
        let magnitude = i32::from(level).abs();
        let token = magnitude.min(TOKEN_STEP) as usize;
        let large = if index == last {
            let cdf = &mut cdf.eob_base_tok[class][chroma][block.end_context(last)];
            sink.symbol(cdf, 2, token - 1);
            near.end_large(place)
        } else {
            let (low, large) = near.contexts(&known, place);
            sink.symbol(&mut cdf.base_tok[class][chroma][low], 3, token);
            large
        };
        if magnitude >= TOKEN_STEP {
            write_large(sink, &mut large_cdfs[large], magnitude);
        }
        known[place] = kept(magnitude);
    }
    for (index, &level) in levels.iter().enumerate() {
        if level == 0 {
            continue;
        }
        if index == 0 {
            let sign = &mut cdf.dc_sign[chroma][usize::from(block.sign_context)];
            sink.flag(sign, level < 0);
        } else {
            sink.raw(u32::from(level < 0), 1);
        }
        if i32::from(level).abs() >= LARGE {
            write_rest(sink, i32::from(level).abs());
        }
    }
}
