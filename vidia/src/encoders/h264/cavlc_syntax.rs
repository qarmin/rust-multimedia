//! The syntax of macroblocks with CAVLC (7.3.5 of ITU-T H.264).

use super::{
    bits::BitWriter,
    cavlc::{Context, write_block},
    motion::{Around, MbInfo, Partition, Split},
    syntax::{
        AC_LEVELS, BLOCKS, CHROMA_BLOCKS, Kind, LUMA_CBP_ALL, Macroblock, Setting, block_position, predicted_mode,
    },
    tables::small::CODED_PATTERNS_WITH_CHROMA,
};

const INTRA_16X16_BASE: u32 = 1;
const INTRA_IN_P_SLICE: u32 = 5;
const MODES_PER_CHROMA_CBP: u32 = 4;
const MODES_PER_LUMA_CBP: u32 = 12;
const SUB_MB_8X8: u32 = 0;
const REMAINING_MODE_BITS: u32 = 3;
const PATTERNS: usize = CODED_PATTERNS_WITH_CHROMA.len();
/// Table 9-4 the other way round: `codeNum` by the pattern, for intra and for inter macroblocks.
static PATTERN_CODES: [[u32; PATTERNS]; 2] = {
    let mut codes = [[0; PATTERNS]; 2];
    let mut code = 0;
    while code < PATTERNS {
        let [intra, inter] = CODED_PATTERNS_WITH_CHROMA[code];
        codes[0][intra as usize] = code as u32;
        codes[1][inter as usize] = code as u32;
        code += 1;
    }
    codes
};

fn average(left: Option<u8>, top: Option<u8>) -> Context {
    Context::Neighbours(match (left, top) {
        (Some(left), Some(top)) => (left + top).div_ceil(2),
        (Some(only), None) | (None, Some(only)) => only,
        (None, None) => 0,
    })
}

/// Code of the number of levels of a block from those of its neighbours in a grid of `side` blocks (9.2.1).
fn context<const N: usize>(
    around: &Around,
    totals: &[u8; N],
    side: usize,
    (bx, by): (usize, usize),
    of: impl Fn(&MbInfo) -> [u8; N],
) -> Context {
    let left = if bx > 0 {
        Some(totals[by * side + bx - 1])
    } else {
        around.left.map(|info| of(info)[by * side + side - 1])
    };
    let top = if by > 0 {
        Some(totals[(by - 1) * side + bx])
    } else {
        around.top.map(|info| of(info)[(side - 1) * side + bx])
    };
    average(left, top)
}

fn write_luma(bits: &mut BitWriter, around: &Around, mb: &Macroblock, info: &mut MbInfo) {
    if mb.is_intra16() {
        let context = context(around, &info.luma_total, BLOCKS, (0, 0), |info| info.luma_total);
        write_block(bits, &mb.levels.luma_dc, context);
    }
    let count = if mb.is_intra16() { AC_LEVELS } else { 16 };
    for (index, levels) in mb.levels.luma.as_chunks::<16>().0.iter().enumerate() {
        if mb.cbp & (1 << (index / 4)) == 0 {
            continue;
        }
        let (bx, by) = block_position(index);
        let context = context(around, &info.luma_total, BLOCKS, (bx, by), |info| info.luma_total);
        info.luma_total[by * BLOCKS + bx] = write_block(bits, &levels[..count], context);
    }
}

fn write_chroma(bits: &mut BitWriter, around: &Around, mb: &Macroblock, info: &mut MbInfo) {
    if mb.cbp >> 4 > 0 {
        for levels in &mb.levels.chroma_dc {
            write_block(bits, levels, Context::ChromaDc);
        }
    }
    if mb.cbp >> 4 < 2 {
        return;
    }
    for plane in 0..2 {
        for (raster, levels) in mb.levels.chroma[plane].iter().enumerate() {
            let position = (raster % CHROMA_BLOCKS, raster / CHROMA_BLOCKS);
            let context = context(around, &info.chroma_total[plane], CHROMA_BLOCKS, position, |info| {
                info.chroma_total[plane]
            });
            info.chroma_total[plane][raster] = write_block(bits, &levels[..AC_LEVELS], context);
        }
    }
}

fn write_partition(bits: &mut BitWriter, setting: &Setting, partition: &Partition) {
    bits.ue(match partition.split {
        Split::Direct | Split::Whole => 0,
        Split::Wide => 1,
        Split::Tall => 2,
        Split::Quad => 3,
    });
    if partition.split == Split::Quad {
        for _ in 0..4 {
            bits.ue(SUB_MB_8X8);
        }
    }
    for (_, motion) in partition.parts() {
        match setting.references[0] {
            0 | 1 => {}
            // with two pictures one inverted bit
            2 => bits.flag(motion.refs[0] == 0),
            _ => bits.ue(motion.refs[0] as u32),
        }
    }
    for (shape, motion) in partition.parts() {
        let predicted = setting.around.predict(shape, &partition.motion, 0, motion.refs[0]);
        bits.se(motion.vectors[0].0 - predicted.0);
        bits.se(motion.vectors[0].1 - predicted.1);
    }
}

/// Writes a whole macroblock of a key or a P picture with the change `delta` of the quantiser and returns what its neighbours need, all but the quantiser. Skipped
/// macroblocks are counted in `skips` and written with the next other one.
pub(super) fn write_macroblock(
    bits: &mut BitWriter,
    skips: &mut u32,
    setting: &Setting,
    mb: &Macroblock,
    delta: i32,
) -> MbInfo {
    let around = &setting.around;
    let mut info = MbInfo {
        inter: mb.is_inter(),
        intra16: mb.is_intra16(),
        cbp: mb.cbp,
        chroma_mode: mb.chroma_mode as u8,
        ..MbInfo::default()
    };
    let in_p = !setting.is_key();
    if let Kind::Inter(partition) = mb.kind {
        info.motion = partition.motion;
        if mb.is_skipped(setting) {
            info.skipped = true;
            *skips += 1;
            return info;
        }
    }
    if in_p {
        bits.ue(std::mem::take(skips));
    }
    let intra_base = if in_p { INTRA_IN_P_SLICE } else { 0 };
    let chroma_cbp = mb.cbp >> 4;
    match mb.kind {
        Kind::Intra16(mode) => {
            let with_luma = u32::from(mb.cbp & LUMA_CBP_ALL != 0);
            bits.ue(intra_base
                + INTRA_16X16_BASE
                + mode as u32
                + MODES_PER_CHROMA_CBP * u32::from(chroma_cbp)
                + MODES_PER_LUMA_CBP * with_luma);
            bits.ue(mb.chroma_mode as u32);
        }
        Kind::Intra4(modes) => {
            bits.ue(intra_base);
            info.intra4 = true;
            info.modes = modes;
            for index in 0..16 {
                let (bx, by) = block_position(index);
                let expected = predicted_mode(around, &modes, bx, by);
                let mode = modes[by * BLOCKS + bx];
                bits.flag(mode == expected);
                if mode != expected {
                    bits.put(
                        u32::from(if mode < expected { mode } else { mode - 1 }),
                        REMAINING_MODE_BITS,
                    );
                }
            }
            bits.ue(mb.chroma_mode as u32);
            bits.ue(PATTERN_CODES[0][usize::from(mb.cbp)]);
        }
        Kind::Inter(partition) => {
            write_partition(bits, setting, &partition);
            bits.ue(PATTERN_CODES[1][usize::from(mb.cbp)]);
        }
    }
    if mb.has_quantiser() {
        bits.se(delta);
    }
    write_luma(bits, around, mb, &mut info);
    write_chroma(bits, around, mb, &mut info);
    info
}
