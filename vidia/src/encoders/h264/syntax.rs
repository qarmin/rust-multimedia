//! A decided macroblock and its syntax with CABAC (7.3.5 of ITU-T H.264 with the contexts of 9.3.3.1). The same functions write the stream, count
//! bits for the decisions and move contexts, depending on the `Sink`.

use super::{
    cabac::{Category, Sink, ctx, residual, residual8},
    intra::DC,
    motion::{Around, MbInfo, Motion, Partition, Split},
    motion_syntax::{B_INTRA, write_b_type, write_partition},
    picture::{ChromaMode, LumaMode},
};

pub(super) const BLOCKS: usize = 4;
pub(super) const CHROMA_BLOCKS: usize = 2;
const REMAINING_MODE_BITS: u32 = 3;
/// Levels of a block whose DC is coded apart.
pub(super) const AC_LEVELS: usize = 15;
pub(super) const LUMA_CBP_ALL: u8 = 0b1111;
const CBP_CHROMA_AC: usize = 4;
const CODED_BLOCK_LUMA_DC: usize = ctx::CODED_BLOCK[Category::LumaDc as usize];
const CODED_BLOCK_CHROMA_DC: usize = ctx::CODED_BLOCK[Category::ChromaDc as usize];

/// Position of the 4x4 block `index` in the order of the bit stream, in blocks.
pub(super) const fn block_position(index: usize) -> (usize, usize) {
    (
        (index & 1) + 2 * ((index >> 2) & 1),
        ((index >> 1) & 1) + 2 * (index >> 3),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Intra16(LumaMode),
    /// Intra 4x4, or Intra 8x8 with the large transform; the mode of every 4x4 position, row after row.
    Intra4([u8; 16]),
    Inter(Partition),
}

/// Quantised coefficients in the order of their scans.
#[derive(Debug, Clone)]
pub(super) struct Levels {
    pub(super) luma_dc: [i16; 16],
    /// Block after block in the order of the bit stream, 16 levels each or 64 with the large transform; AC levels begin at the first place.
    pub(super) luma: [i16; 256],
    pub(super) chroma_dc: [[i16; 4]; 2],
    pub(super) chroma: [[[i16; 16]; 4]; 2],
}

impl Levels {
    pub(super) const NONE: Self = Self {
        luma_dc: [0; 16],
        luma: [0; 256],
        chroma_dc: [[0; 4]; 2],
        chroma: [[[0; 16]; 4]; 2],
    };
}

#[derive(Debug, Clone)]
pub(super) struct Macroblock {
    pub(super) kind: Kind,
    pub(super) chroma_mode: ChromaMode,
    pub(super) transform8: bool,
    /// Bit `i` is set when the 8x8 block `i` of luma has levels; above them 0 for chroma without levels, 1 with DC and 2 with all.
    pub(super) cbp: u8,
    pub(super) levels: Levels,
}

impl Macroblock {
    pub(super) const fn is_inter(&self) -> bool {
        matches!(self.kind, Kind::Inter(_))
    }

    pub(super) const fn is_intra16(&self) -> bool {
        matches!(self.kind, Kind::Intra16(_))
    }

    /// Whether the macroblock says nothing that a skipped one does not.
    pub(super) fn is_skipped(&self, setting: &Setting) -> bool {
        let Kind::Inter(partition) = self.kind else {
            return false;
        };
        self.cbp == 0
            && match partition.split {
                Split::Direct => true,
                Split::Whole => {
                    setting.is_p() && partition.motion[0] == Motion::one(0, 0, setting.around.skip_vector())
                }
                _ => false,
            }
    }

    /// Whether the syntax has a change of the quantiser.
    pub(super) const fn has_quantiser(&self) -> bool {
        self.cbp != 0 || self.is_intra16()
    }
}

/// What the syntax depends on besides the macroblock.
#[derive(Clone, Copy)]
pub(super) struct Setting<'a> {
    pub(super) around: Around<'a>,
    /// Pictures in each list, none in a key picture and only in the first list of a P picture.
    pub(super) references: [usize; 2],
}

impl Setting<'_> {
    pub(super) const fn is_key(&self) -> bool {
        self.references[0] == 0
    }

    pub(super) const fn is_b(&self) -> bool {
        self.references[1] > 0
    }

    const fn is_p(&self) -> bool {
        !self.is_key() && !self.is_b()
    }
}

/// The mode that a decoder expects for the block, from its left and upper neighbours (8.3.1.1).
pub(super) fn predicted_mode(around: &Around, current: &[u8; 16], bx: usize, by: usize) -> u8 {
    let outside = |info: Option<&MbInfo>, at: usize| info.map(|info| if info.intra4 { info.modes[at] } else { DC });
    let left = if bx > 0 {
        Some(current[by * BLOCKS + bx - 1])
    } else {
        outside(around.left, by * BLOCKS + BLOCKS - 1)
    };
    let top = if by > 0 {
        Some(current[(by - 1) * BLOCKS + bx])
    } else {
        outside(around.top, (BLOCKS - 1) * BLOCKS + bx)
    };
    match (left, top) {
        (Some(left), Some(top)) => left.min(top),
        _ => DC,
    }
}

/// The bits after which the mode of a block is known.
pub(super) fn write_block_mode(sink: &mut impl Sink, mode: u8, expected: u8) {
    sink.encode(ctx::PREV_INTRA4_FLAG, mode == expected);
    if mode != expected {
        let remaining = u32::from(if mode < expected { mode } else { mode - 1 });
        for bit in 0..REMAINING_MODE_BITS {
            sink.encode(ctx::REM_INTRA4, remaining >> bit & 1 == 1);
        }
    }
}

/// Context of the bit of an 8x8 block in the pattern, from the bits before it.
fn luma_cbp_context(around: &Around, cbp: u8, group: usize) -> usize {
    let outside = |info: Option<&MbInfo>, group: usize| info.is_none_or(|info| info.cbp >> group & 1 == 1);
    let current = |index: usize| cbp >> index & 1 == 1;
    let (a, b) = match group {
        0 => (outside(around.left, 1), outside(around.top, 2)),
        1 => (current(0), outside(around.top, 3)),
        2 => (outside(around.left, 3), current(0)),
        _ => (current(2), current(1)),
    };
    ctx::CBP_LUMA + usize::from(!a) + 2 * usize::from(!b)
}

pub(super) fn write_luma_cbp(sink: &mut impl Sink, around: &Around, cbp: u8, group: usize) {
    sink.encode(luma_cbp_context(around, cbp, group), cbp >> group & 1 == 1);
}

pub(super) fn write_chroma_cbp(sink: &mut impl Sink, around: &Around, chroma: u8) {
    let level = |info: Option<&MbInfo>| info.map_or(0, |info| info.cbp >> 4);
    let (a, b) = (level(around.left), level(around.top));
    sink.encode(
        ctx::CBP_CHROMA + usize::from(a > 0) + 2 * usize::from(b > 0),
        chroma > 0,
    );
    if chroma > 0 {
        let increment = usize::from(a == 2) + 2 * usize::from(b == 2);
        sink.encode(ctx::CBP_CHROMA + CBP_CHROMA_AC + increment, chroma == 2);
    }
}

pub(super) fn count(around: &Around, holds: impl Fn(&MbInfo) -> bool) -> usize {
    usize::from(around.left.is_some_and(&holds)) + usize::from(around.top.is_some_and(&holds))
}

pub(super) fn write_skip(sink: &mut impl Sink, setting: &Setting, skipped: bool) {
    let first = if setting.is_b() { ctx::MB_SKIP_B } else { ctx::MB_SKIP_P };
    sink.encode(first + count(&setting.around, |info| !info.skipped), skipped);
}

pub(super) fn write_transform_size(sink: &mut impl Sink, around: &Around, large: bool) {
    sink.encode(ctx::TRANSFORM_8X8 + count(around, |info| info.transform8), large);
}

pub(super) fn write_chroma_mode(sink: &mut impl Sink, around: &Around, mode: ChromaMode) {
    let value = mode as u8;
    sink.encode(
        ctx::CHROMA_MODE + count(around, |info| info.chroma_mode != 0),
        value > 0,
    );
    if value > 0 {
        sink.encode(ctx::CHROMA_MODE + 3, value > 1);
    }
    if value > 1 {
        sink.encode(ctx::CHROMA_MODE + 3, value > 2);
    }
}

/// `mb_type` of an intra macroblock; that of Intra 16x16 (`luma_mode`) carries the pattern.
pub(super) fn write_intra_type(sink: &mut impl Sink, setting: &Setting, luma_mode: Option<LumaMode>, cbp: u8) {
    let after_prefix = if setting.is_b() {
        write_b_type(sink, setting, B_INTRA);
        Some(ctx::MB_TYPE_INTRA_IN_B)
    } else if setting.is_p() {
        sink.encode(ctx::MB_TYPE_P, true);
        Some(ctx::MB_TYPE_INTRA_IN_P)
    } else {
        None
    };
    if let Some(first) = after_prefix {
        sink.encode(first, luma_mode.is_some());
    } else {
        sink.encode(
            ctx::MB_TYPE_I + count(&setting.around, |info| info.intra16),
            luma_mode.is_some(),
        );
    }
    let Some(mode) = luma_mode else { return };
    sink.terminate(false);
    let [luma, chroma, chroma_more, mode_first, mode_second] = if let Some(first) = after_prefix {
        [1, 2, 2, 3, 3].map(|increment| first + increment)
    } else {
        [3, 4, 5, 6, 7].map(|increment| ctx::MB_TYPE_I + increment)
    };
    let chroma_cbp = cbp >> 4;
    sink.encode(luma, cbp & LUMA_CBP_ALL != 0);
    sink.encode(chroma, chroma_cbp > 0);
    if chroma_cbp > 0 {
        sink.encode(chroma_more, chroma_cbp == 2);
    }
    sink.encode(mode_first, (mode as u32) >> 1 == 1);
    sink.encode(mode_second, (mode as u32) & 1 == 1);
}

/// `mb_qp_delta`; `after_change` tells whether the macroblock before had one that is not zero.
fn write_quantiser(sink: &mut impl Sink, delta: i32, after_change: bool) {
    let mapped = if delta > 0 { delta * 2 - 1 } else { -delta * 2 };
    for bin in 0..=mapped {
        let increment = match bin {
            0 => usize::from(after_change),
            1 => 2,
            _ => 3,
        };
        sink.encode(ctx::QP_DELTA + increment, bin < mapped);
    }
}

/// Context of `coded_block_flag` of a 4x4 block of luma; `totals` are the levels of the macroblock so far.
pub(super) fn luma_flag_context(
    around: &Around,
    totals: &[u8; 16],
    (bx, by): (usize, usize),
    category: Category,
    intra: bool,
) -> usize {
    let outside = |info: Option<&MbInfo>, at: usize| info.map_or(intra, |info| info.luma_total[at] != 0);
    let left = if bx > 0 {
        totals[by * BLOCKS + bx - 1] != 0
    } else {
        outside(around.left, by * BLOCKS + BLOCKS - 1)
    };
    let top = if by > 0 {
        totals[(by - 1) * BLOCKS + bx] != 0
    } else {
        outside(around.top, (BLOCKS - 1) * BLOCKS + bx)
    };
    ctx::CODED_BLOCK[category as usize] + usize::from(left) + 2 * usize::from(top)
}

pub(super) fn chroma_flag_context(
    around: &Around,
    totals: [[u8; 4]; 2],
    plane: usize,
    (bx, by): (usize, usize),
    intra: bool,
) -> usize {
    let outside = |info: Option<&MbInfo>, at: usize| info.map_or(intra, |info| info.chroma_total[plane][at] != 0);
    let left = if bx > 0 {
        totals[plane][by * CHROMA_BLOCKS + bx - 1] != 0
    } else {
        outside(around.left, by * CHROMA_BLOCKS + CHROMA_BLOCKS - 1)
    };
    let top = if by > 0 {
        totals[plane][(by - 1) * CHROMA_BLOCKS + bx] != 0
    } else {
        outside(around.top, (CHROMA_BLOCKS - 1) * CHROMA_BLOCKS + bx)
    };
    ctx::CODED_BLOCK[Category::ChromaAc as usize] + usize::from(left) + 2 * usize::from(top)
}

/// Context of the flag of the DC block of luma (0), Cb (1) or Cr (2).
pub(super) fn dc_flag_context(around: &Around, which: usize, intra: bool) -> usize {
    let set = |info: Option<&MbInfo>| usize::from(info.map_or(intra, |info| info.dc_cbf[which]));
    let base = if which == 0 {
        CODED_BLOCK_LUMA_DC
    } else {
        CODED_BLOCK_CHROMA_DC
    };
    base + set(around.left) + 2 * set(around.top)
}

pub(super) fn total(levels: &[i16]) -> u8 {
    levels.iter().filter(|&&level| level != 0).count() as u8
}

fn write_luma(sink: &mut impl Sink, around: &Around, mb: &Macroblock, info: &mut MbInfo) {
    let intra = !mb.is_inter();
    if mb.is_intra16() {
        let flag = dc_flag_context(around, 0, intra);
        info.dc_cbf[0] = residual(sink, Category::LumaDc, flag, &mb.levels.luma_dc);
    }
    if mb.transform8 {
        for (quadrant, levels) in mb.levels.luma.as_chunks::<64>().0.iter().enumerate() {
            if mb.cbp & (1 << quadrant) == 0 {
                continue;
            }
            residual8(sink, levels);
            let count = total(levels).div_ceil(4);
            for sub in 0..4 {
                let (bx, by) = block_position(quadrant * 4 + sub);
                info.luma_total[by * BLOCKS + bx] = count;
            }
        }
        return;
    }
    for (index, levels) in mb.levels.luma.as_chunks::<16>().0.iter().enumerate() {
        if mb.cbp & (1 << (index / 4)) == 0 {
            continue;
        }
        let (bx, by) = block_position(index);
        let (category, levels) = if mb.is_intra16() {
            (Category::LumaAc, &levels[..AC_LEVELS])
        } else {
            (Category::Luma, &levels[..])
        };
        let flag = luma_flag_context(around, &info.luma_total, (bx, by), category, intra);
        residual(sink, category, flag, levels);
        info.luma_total[by * BLOCKS + bx] = total(levels);
    }
}

fn write_chroma(sink: &mut impl Sink, around: &Around, mb: &Macroblock, info: &mut MbInfo) {
    let intra = !mb.is_inter();
    if mb.cbp >> 4 == 0 {
        return;
    }
    for plane in 0..2 {
        let flag = dc_flag_context(around, 1 + plane, intra);
        info.dc_cbf[1 + plane] = residual(sink, Category::ChromaDc, flag, &mb.levels.chroma_dc[plane]);
    }
    if mb.cbp >> 4 < 2 {
        return;
    }
    for plane in 0..2 {
        for (raster, levels) in mb.levels.chroma[plane].iter().enumerate() {
            let position = (raster % CHROMA_BLOCKS, raster / CHROMA_BLOCKS);
            let flag = chroma_flag_context(around, info.chroma_total, plane, position, intra);
            residual(sink, Category::ChromaAc, flag, &levels[..AC_LEVELS]);
            info.chroma_total[plane][raster] = total(&levels[..AC_LEVELS]);
        }
    }
}

/// Writes a whole macroblock and returns what its neighbours need, all but the quantiser. `change` is the change of the quantiser, and whether
/// the one before was not zero.
pub(super) fn write_macroblock(
    sink: &mut impl Sink,
    setting: &Setting,
    mb: &Macroblock,
    change: (i32, bool),
) -> MbInfo {
    let around = &setting.around;
    let mut info = MbInfo {
        inter: mb.is_inter(),
        intra16: mb.is_intra16(),
        transform8: mb.transform8,
        cbp: mb.cbp,
        chroma_mode: mb.chroma_mode as u8,
        ..MbInfo::default()
    };
    if !setting.is_key() {
        info.skipped = mb.is_skipped(setting);
        write_skip(sink, setting, info.skipped);
    }
    match mb.kind {
        Kind::Intra16(mode) => {
            write_intra_type(sink, setting, Some(mode), mb.cbp);
            write_chroma_mode(sink, around, mb.chroma_mode);
        }
        Kind::Intra4(modes) => {
            write_intra_type(sink, setting, None, mb.cbp);
            write_transform_size(sink, around, mb.transform8);
            info.intra4 = true;
            info.modes = modes;
            for index in (0..16).step_by(if mb.transform8 { 4 } else { 1 }) {
                let (bx, by) = block_position(index);
                write_block_mode(sink, modes[by * BLOCKS + bx], predicted_mode(around, &modes, bx, by));
            }
            write_chroma_mode(sink, around, mb.chroma_mode);
        }
        Kind::Inter(partition) => {
            info.motion = partition.motion;
            info.derived = partition.derived;
            info.direct = info.skipped || partition.split == Split::Direct;
            if info.skipped {
                return info;
            }
            info.mvds = write_partition(sink, setting, &partition);
        }
    }
    if !mb.is_intra16() {
        for group in 0..4 {
            write_luma_cbp(sink, around, mb.cbp, group);
        }
        write_chroma_cbp(sink, around, mb.cbp >> 4);
        if mb.is_inter() && mb.cbp & LUMA_CBP_ALL != 0 {
            write_transform_size(sink, around, mb.transform8);
        }
    }
    if mb.has_quantiser() {
        write_quantiser(sink, change.0, change.1);
    }
    write_luma(sink, around, mb, &mut info);
    write_chroma(sink, around, mb, &mut info);
    info
}
