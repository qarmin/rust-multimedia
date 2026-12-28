//! Writes the syntax of one coding tree unit with CABAC.

use crate::encoders::hevc::engine::{
    cabac::{BinSink, context, exp_golomb_bypass},
    frame::{CTB_LOG2, CuData, Frame, InterInfo, MIN_CB_LOG2, PartMode, PuInfo, TuData, ZONE_LOG2},
    inter::{MAX_MERGE_CANDIDATES, Pu},
    intra_unit::{CHROMA_DERIVED, likely_modes},
    pixel::Pixel,
    residual::{Shape, write_residual},
    sao::{self, CtbSao},
    scan::Scan,
};

/// `split_transform_flag` has a context for each size below this one.
pub const LARGEST_TRANSFORM_LOG2: usize = 5;

pub fn write_ctu<S: Pixel>(cabac: &mut impl BinSink, f: &Frame<S>, x: usize, y: usize, cus: &[CuData]) {
    let mut next = 0;
    quadtree(cabac, f, x, y, CTB_LOG2, cus, &mut next);
    debug_assert_eq!(next, cus.len());
}

fn quadtree<S: Pixel>(
    cabac: &mut impl BinSink,
    f: &Frame<S>,
    x: usize,
    y: usize,
    log2: usize,
    cus: &[CuData],
    next: &mut usize,
) {
    if log2 >= ZONE_LOG2 {
        cabac.enter_zone(f.zone_changes[f.zone(x, y)]);
    }
    let size = 1 << log2;
    let fits = x + size <= f.width && y + size <= f.height;
    let split = if log2 > MIN_CB_LOG2 {
        let split = if fits { cus[*next].log2 < log2 } else { true };
        if fits {
            let cqt = (CTB_LOG2 - log2) as u8;
            let l = x > 0 && f.cell(x - 1, y).depth > cqt;
            let a = y > 0 && f.cell(x, y - 1).depth > cqt;
            cabac.bin(context::SPLIT_CODING + usize::from(l) + usize::from(a), split);
        }
        split
    } else {
        false
    };
    if split {
        let half = size / 2;
        for i in 0..4 {
            let (cx, cy) = (x + (i & 1) * half, y + (i >> 1) * half);
            if cx < f.width && cy < f.height {
                quadtree(cabac, f, cx, cy, log2 - 1, cus, next);
            }
        }
    } else {
        coding_unit(cabac, f, &cus[*next]);
        *next += 1;
    }
}

pub fn merge_idx(cabac: &mut impl BinSink, idx: usize) {
    let max = MAX_MERGE_CANDIDATES - 1;
    for i in 0..max {
        let bit = idx > i;
        if i == 0 {
            cabac.bin(context::MERGE_INDEX, bit);
        } else {
            cabac.bypass(bit);
        }
        if !bit {
            break;
        }
    }
}

pub fn mvd_coding(cabac: &mut impl BinSink, d: [i32; 2]) {
    let a = [d[0].unsigned_abs(), d[1].unsigned_abs()];
    cabac.bin(context::DIFFERENCE_ABOVE_0, a[0] > 0);
    cabac.bin(context::DIFFERENCE_ABOVE_0, a[1] > 0);
    for v in a {
        if v > 0 {
            cabac.bin(context::DIFFERENCE_ABOVE_1, v > 1);
        }
    }
    for (i, v) in a.into_iter().enumerate() {
        if v > 0 {
            if v > 1 {
                exp_golomb_bypass(cabac, v - 2, 1);
            }
            cabac.bypass(d[i] < 0);
        }
    }
}

fn prediction_unit<S: Pixel>(cabac: &mut impl BinSink, f: &Frame<S>, cu: &CuData, pu: &PuInfo, uni_only: bool) {
    cabac.bin(context::MERGE, pu.merge_idx.is_some());
    if let Some(idx) = pu.merge_idx {
        merge_idx(cabac, idx);
        return;
    }
    if f.b_slice {
        let depth_ctx = context::DIRECTION + (CTB_LOG2 - cu.log2);
        if uni_only {
            cabac.bin(context::DIRECTION + 4, pu.used[1]);
        } else if pu.used == [true, true] {
            cabac.bin(depth_ctx, true);
        } else {
            cabac.bin(depth_ctx, false);
            cabac.bin(context::DIRECTION + 4, pu.used[1]);
        }
    }
    for list in 0..2 {
        if pu.used[list] {
            mvd_coding(cabac, pu.mvd[list]);
            cabac.bin(context::PREDICTOR, pu.mvp_flag[list] == 1);
        }
    }
}

fn inter_unit<S: Pixel>(cabac: &mut impl BinSink, f: &Frame<S>, cu: &CuData, info: &InterInfo) {
    cabac.bin(context::PARTITION, info.part == PartMode::Whole);
    if info.part != PartMode::Whole {
        cabac.bin(context::PARTITION + 1, info.part == PartMode::Horizontal);
    }
    let units = Pu::split(Pu::square(cu.x, cu.y, 1 << cu.log2), info.part);
    for (pu, unit) in info.pus.iter().zip(units) {
        prediction_unit(cabac, f, cu, pu, unit.uni_only());
    }
    if info.part != PartMode::Whole || info.pus[0].merge_idx.is_none() {
        cabac.bin(context::ROOT_RESIDUAL, info.root_cbf);
    }
    if info.root_cbf {
        if cu.log2 > LARGEST_TRANSFORM_LOG2 {
            divided_transforms(cabac, cu);
            return;
        }
        let tu = &cu.tus[0];
        cabac.bin(context::SPLIT_TRANSFORM + LARGEST_TRANSFORM_LOG2 - cu.log2, false);
        cabac.bin(context::CHROMA_RESIDUAL, tu.cb.is_some());
        cabac.bin(context::CHROMA_RESIDUAL, tu.cr.is_some());
        if tu.cb.is_some() || tu.cr.is_some() {
            cabac.bin(context::LUMA_RESIDUAL + 1, tu.luma.is_some());
        }
        transform_unit(cabac, cu, tu, true);
    }
}

/// The transforms of a block that is larger than any of them, and therefore divided without a flag that tells so.
fn divided_transforms(cabac: &mut impl BinSink, cu: &CuData) {
    let has_cb = cu.tus.iter().any(|tu| tu.cb.is_some());
    let has_cr = cu.tus.iter().any(|tu| tu.cr.is_some());
    cabac.bin(context::CHROMA_RESIDUAL, has_cb);
    cabac.bin(context::CHROMA_RESIDUAL, has_cr);
    for tu in &cu.tus {
        for (is_possible, levels) in [(has_cb, &tu.cb), (has_cr, &tu.cr)] {
            if is_possible {
                cabac.bin(context::CHROMA_RESIDUAL + 1, levels.is_some());
            }
        }
        cabac.bin(context::LUMA_RESIDUAL, tu.luma.is_some());
        transform_unit(cabac, cu, tu, true);
    }
}

fn coding_unit<S: Pixel>(cabac: &mut impl BinSink, f: &Frame<S>, cu: &CuData) {
    if f.p_slice {
        let skip = cu.inter.as_ref().is_some_and(|i| i.skip);
        let l = cu.x > 0 && f.cell(cu.x - 1, cu.y).skip;
        let a = cu.y > 0 && f.cell(cu.x, cu.y - 1).skip;
        cabac.bin(context::SKIP + usize::from(l) + usize::from(a), skip);
        if skip {
            merge_idx(cabac, cu.inter.as_ref().and_then(|i| i.pus[0].merge_idx).unwrap_or(0));
            return;
        }
        cabac.bin(context::PREDICTION_MODE, cu.inter.is_none());
    }
    if let Some(info) = &cu.inter {
        inter_unit(cabac, f, cu, info);
        return;
    }
    if cu.log2 == MIN_CB_LOG2 {
        cabac.bin(context::PARTITION, !cu.nxn);
    }
    let parts = if cu.nxn { 4 } else { 1 };
    let part_size = if cu.nxn { 4 } else { 1 << cu.log2 };
    let mut coded = Vec::with_capacity(parts);
    for p in 0..parts {
        let (px, py) = (cu.x + (p & 1) * part_size, cu.y + (p >> 1) * part_size);
        let mode = f.cell(px, py).mode;
        let (left, above) = f.neighbour_modes(px, py);
        let mpm = likely_modes(left, above);
        let idx = mpm.iter().position(|&m| m == mode);
        cabac.bin(context::LIKELY_INTRA_MODE, idx.is_some());
        coded.push((mode, mpm, idx));
    }
    for (mode, mpm, idx) in coded {
        match idx {
            Some(0) => cabac.bypass(false),
            Some(i) => {
                cabac.bypass(true);
                cabac.bypass(i == 2);
            }
            None => {
                let rem = u32::from(mode) - mpm.iter().filter(|&&m| m < mode).count() as u32;
                cabac.bypass_bits(rem, 5);
            }
        }
    }
    cabac.bin(context::CHROMA_INTRA_MODE, cu.chroma_index != CHROMA_DERIVED);
    if cu.chroma_index != CHROMA_DERIVED {
        cabac.bypass_bits(u32::from(cu.chroma_index), 2);
    }
    transform_tree(cabac, cu);
}

fn transform_tree(cabac: &mut impl BinSink, cu: &CuData) {
    if cu.log2 > LARGEST_TRANSFORM_LOG2 {
        divided_transforms(cabac, cu);
        return;
    }
    let cb = cu.tus.iter().any(|t| t.cb.is_some());
    let cr = cu.tus.iter().any(|t| t.cr.is_some());
    if cu.log2 > 2 {
        cabac.bin(context::CHROMA_RESIDUAL, cb);
        cabac.bin(context::CHROMA_RESIDUAL, cr);
    }
    if cu.nxn {
        for (i, tu) in cu.tus.iter().enumerate() {
            cabac.bin(context::LUMA_RESIDUAL, tu.luma.is_some());
            transform_unit(cabac, cu, tu, i == 3);
        }
    } else {
        let tu = &cu.tus[0];
        cabac.bin(context::LUMA_RESIDUAL + 1, tu.luma.is_some());
        transform_unit(cabac, cu, tu, true);
    }
}

fn transform_unit(cabac: &mut impl BinSink, cu: &CuData, tu: &TuData, with_chroma: bool) {
    // chroma of blocks of 4x4 comes with the last one, but counts for all of them
    let units = if cu.nxn { &cu.tus[..] } else { std::slice::from_ref(tu) };
    let has_chroma = units.iter().any(|unit| unit.cb.is_some() || unit.cr.is_some());
    if tu.luma.is_some() || has_chroma {
        cabac.change_quantizer();
    }
    if let Some(l) = &tu.luma {
        let scan = if cu.inter.is_some() {
            Scan::Diagonal
        } else {
            Scan::of_mode(tu.luma_mode, tu.log2, true)
        };
        write_residual(
            cabac,
            l,
            Shape {
                log2_side: tu.log2,
                is_luma: true,
                scan,
            },
        );
    }
    if with_chroma {
        let log2c = if tu.log2 == 2 { 2 } else { tu.log2 - 1 };
        let scan = if cu.inter.is_some() {
            Scan::Diagonal
        } else {
            Scan::of_mode(cu.chroma_mode, log2c, false)
        };
        for c in [&tu.cb, &tu.cr].into_iter().flatten() {
            write_residual(
                cabac,
                c,
                Shape {
                    log2_side: log2c,
                    is_luma: false,
                    scan,
                },
            );
        }
    }
}

pub fn write_sao(cabac: &mut impl BinSink, sao: &CtbSao, most: i32, rx: usize, ry: usize) {
    if rx > 0 {
        cabac.bin(context::SAO_MERGE, sao.merge_left);
    }
    if ry > 0 && !sao.merge_left {
        cabac.bin(context::SAO_MERGE, sao.merge_up);
    }
    if sao.merge_left || sao.merge_up {
        return;
    }
    for (c, comp) in sao.comp.iter().enumerate() {
        if c < 2 {
            cabac.bin(context::SAO_KIND, comp.ty != sao::OFF);
            if comp.ty != sao::OFF {
                cabac.bypass(comp.ty == sao::EDGE);
            }
        }
        if comp.ty == sao::OFF {
            continue;
        }
        for o in comp.offsets {
            let a = u32::from(o.unsigned_abs());
            for _ in 0..a {
                cabac.bypass(true);
            }
            if a < most as u32 {
                cabac.bypass(false);
            }
        }
        if comp.ty == sao::BAND {
            for o in comp.offsets {
                if o != 0 {
                    cabac.bypass(o < 0);
                }
            }
            cabac.bypass_bits(u32::from(comp.band_pos), 5);
        } else if c < 2 {
            cabac.bypass_bits(u32::from(comp.eo_class), 2);
        }
    }
}
