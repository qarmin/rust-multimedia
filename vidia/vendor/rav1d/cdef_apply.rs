#![deny(unsafe_code)]

use std::cmp;
use std::ffi::{c_int, c_uint};

use crate::decoders::av1::rav1d::libc::ptrdiff_t;

use crate::decoders::av1::rav1d::align::AlignedVec64;
use crate::decoders::av1::rav1d::cdef::{cdef_filter_block, cdef_find_direction, CdefRows};
use crate::decoders::av1::rav1d::disjoint_mut::DisjointMut;
use crate::decoders::av1::rav1d::include::common::bitdepth::{BitDepth, BPC};
use crate::decoders::av1::rav1d::include::common::intops::ulog2;
use crate::decoders::av1::rav1d::include::dav1d::headers::Rav1dPixelLayout;
use crate::decoders::av1::rav1d::include::dav1d::picture::Rav1dPictureDataComponentOffset;
use crate::decoders::av1::rav1d::internal::{Rav1dContext, Rav1dFrameData, Rav1dTaskContext};
use crate::decoders::av1::rav1d::pic_or_buf::PicOrBuf;
use crate::decoders::av1::rav1d::strided::{Strided as _, WithStride};
use crate::decoders::av1::rav1d::with_offset::WithOffset;

/// `dst_buf` is a buffer of [`BitDepth::Pixel`] elements.
fn backup2lines<BD: BitDepth>(
    dst_buf: &DisjointMut<AlignedVec64<u8>>,
    dst_off: [usize; 3],
    src: [Rav1dPictureDataComponentOffset; 3],
    layout: Rav1dPixelLayout,
) {
    let y_stride = src[0].pixel_stride::<BD>();
    let y_len = 2 * y_stride.unsigned_abs();
    let y_strides = if y_stride < 0 { 1 } else { 0 };
    let y_src = src[0] + (6 + y_strides) * y_stride;
    let y_dst_offset = dst_off[0].wrapping_add_signed(y_strides * y_stride);
    BD::pixel_copy(
        &mut dst_buf.mut_slice_as((y_dst_offset.., ..y_len)),
        &y_src.slice::<BD>(y_len),
        y_len,
    );

    if layout == Rav1dPixelLayout::I400 {
        return;
    }

    for pl in 1..3 {
        let uv_stride = src[pl].pixel_stride::<BD>();
        let uv_len = 2 * uv_stride.unsigned_abs();
        let uv_strides = if uv_stride < 0 { 1 } else { 0 };
        let uv_src_strides = match layout {
            Rav1dPixelLayout::I420 => 2,
            _ => 6,
        };
        let uv_src = src[pl] + (uv_src_strides + uv_strides) * uv_stride;
        let uv_dst_offset = dst_off[pl].wrapping_add_signed(uv_strides * uv_stride);
        BD::pixel_copy(
            &mut dst_buf.mut_slice_as((uv_dst_offset.., ..uv_len)),
            &uv_src.slice::<BD>(uv_len),
            uv_len,
        );
    }
}

fn in_buffer<'a>(
    rows: WithOffset<&'a DisjointMut<AlignedVec64<u8>>>,
    stride: ptrdiff_t,
) -> WithOffset<PicOrBuf<'a, AlignedVec64<u8>>> {
    WithOffset {
        data: PicOrBuf::Buf(WithStride { buf: rows.data, stride }),
        offset: rows.offset,
    }
}

fn adjust_strength(strength: c_int, var: c_uint) -> c_int {
    if var == 0 {
        return 0;
    }

    let i = if var >> 6 != 0 {
        cmp::min(ulog2(var >> 6), 12 as c_int)
    } else {
        0
    };

    strength * (4 + i) + 8 >> 4
}

pub(crate) fn rav1d_cdef_brow<BD: BitDepth>(
    c: &Rav1dContext,
    tc: &mut Rav1dTaskContext,
    f: &Rav1dFrameData,
    p: [Rav1dPictureDataComponentOffset; 3],
    lflvl_offset: i32,
    by_start: c_int,
    by_end: c_int,
    sbrow_start: bool,
    sby: c_int,
) {
    let bd = BD::from_c(f.bitdepth_max);

    let bitdepth_min_8 = match BD::BPC {
        BPC::BPC8 => 0,
        BPC::BPC16 => f.cur.p.bpc - 8,
    };
    let mut ptrs = p;
    let sbsz = 16;
    let sb64w = f.sb128w << 1;
    let frame_hdr = &***f.frame_hdr.as_ref().unwrap();
    let damping = (frame_hdr.cdef.damping + bitdepth_min_8) as c_int;
    let layout: Rav1dPixelLayout = f.cur.p.layout;
    let ss_ver = (layout == Rav1dPixelLayout::I420) as c_int;
    let ss_hor = (layout != Rav1dPixelLayout::I444) as c_int;

    static UV_DIRS: [[u8; 8]; 2] = [[0, 1, 2, 3, 4, 5, 6, 7], [7, 0, 2, 4, 5, 6, 6, 6]];
    let uv_dir: &[u8; 8] = &UV_DIRS[(layout == Rav1dPixelLayout::I422) as usize];

    let have_tt = c.tc.len() > 1;
    let sb128 = f.seq_hdr.as_ref().unwrap().sb128;
    let resize = frame_hdr.size.width[0] != frame_hdr.size.width[1];
    let y_stride: ptrdiff_t = BD::pxstride(f.cur.stride[0]);
    let uv_stride: ptrdiff_t = BD::pxstride(f.cur.stride[1]);

    let mut rows = <[CdefRows; 3]>::default();
    let [width, height] = [f.bw as usize * 4, 8];
    let planes = if layout == Rav1dPixelLayout::I400 { 1 } else { 3 };

    for by in (by_start..by_end).step_by(2) {
        let tf = tc.top_pre_cdef_toggle != 0;
        let by_idx = (by & 30) >> 1;
        let have_top = by > 0;
        let have_bottom = by + 2 < f.bh;

        if (!have_tt || sbrow_start || (by + 2) < by_end) && have_bottom {
            // backup pre-filter data for next iteration
            let cdef_top_bak = [
                f.lf.cdef_line[!tf as usize][0]
                    .wrapping_add_signed(have_tt as isize * sby as isize * 4 * y_stride),
                f.lf.cdef_line[!tf as usize][1]
                    .wrapping_add_signed(have_tt as isize * sby as isize * 8 * uv_stride),
                f.lf.cdef_line[!tf as usize][2]
                    .wrapping_add_signed(have_tt as isize * sby as isize * 8 * uv_stride),
            ];
            backup2lines::<BD>(&f.lf.cdef_line_buf, cdef_top_bak, ptrs, layout);
        }

        // The rows above and below the blocks. Workers of other rows of superblocks may have filtered them already, so
        // they are taken from copies then.
        let surroundings = |pl: usize| {
            let [stride, ss_ver] = if pl == 0 { [y_stride, 0] } else { [uv_stride, ss_ver as isize] };
            // rows between the copies of rows of superblocks
            let distance = if pl == 0 { 4 } else { 8 };
            let below_in_picture = WithOffset::pic(ptrs[pl] + (8 >> ss_ver) * stride);
            let cdef_line = |line: usize, row: isize| {
                WithOffset {
                    data: &f.lf.cdef_line_buf,
                    offset: line,
                } + row * stride
            };
            let sby = sby as isize;
            // unfiltered rows around the border of the superblocks from the loop filter
            let deblocked = |row: isize, resized_row: isize| {
                if resize {
                    cdef_line(f.lf.cdef_lpf_line[pl], resized_row)
                } else {
                    WithOffset {
                        data: &f.lf.lr_line_buf,
                        offset: f.lf.lr_lpf_line[pl],
                    } + row * stride
                }
            };
            let own_top = |row: isize| cdef_line(f.lf.cdef_line[tf as usize][pl], row);
            let sb_rows = sby * (4 << sb128);
            let (above, below) = if !have_tt {
                (own_top(0), below_in_picture)
            } else if sbrow_start && by == by_start {
                (deblocked(sb_rows - 4, (sby - 1) * 4), below_in_picture)
            } else if !sbrow_start && by + 2 >= by_end {
                let below = deblocked(sb_rows + 4 * sb128 as isize + 2, sby * 4 + 2);
                (own_top(sby * distance), in_buffer(below, stride))
            } else {
                (own_top(sby * distance), below_in_picture)
            };
            (
                have_top.then(|| in_buffer(above, stride)),
                have_bottom.then_some(below),
            )
        };
        let mut is_filled = false;

        for sbx in 0..sb64w {
            let sb128x = sbx >> 1;
            let sb64_idx = ((by & sbsz) >> 3) + (sbx & 1);
            let mask = &f.lf.mask[(lflvl_offset + sb128x) as usize];
            let cdef_idx = mask.cdef_idx[sb64_idx as usize].get();
            if cdef_idx == -1 {
                continue;
            }
            let y_lvl = frame_hdr.cdef.y_strength[cdef_idx as usize];
            let uv_lvl = frame_hdr.cdef.uv_strength[cdef_idx as usize];
            if y_lvl == 0 && uv_lvl == 0 {
                continue;
            }
            // Create a complete 32-bit mask for the sb row ahead of time.
            let noskip_row = &mask.noskip_mask[by_idx as usize];
            let noskip_mask = (noskip_row[1].get() as u32) << 16 | noskip_row[0].get() as u32;

            let [[y_pri_lvl, y_sec_lvl], [uv_pri_lvl, uv_sec_lvl]] = [y_lvl, uv_lvl].map(|lvl| {
                let sec_lvl = lvl & 3;
                [lvl >> 2, sec_lvl + (sec_lvl == 3) as u8].map(|lvl| (lvl as c_int) << bitdepth_min_8)
            });

            for bx in (sbx * sbsz..cmp::min((sbx + 1) * sbsz, f.bw)).step_by(2) {
                // check if this 8x8 block had any coded coefficients; if not, go to the next block
                if noskip_mask & 3 << (bx & 30) == 0 {
                    continue;
                }
                if !is_filled {
                    for pl in 0..planes {
                        let (above, below) = surroundings(pl);
                        let [ss_hor, ss_ver] = if pl == 0 { [0, 0] } else { [ss_hor, ss_ver] };
                        rows[pl].fill::<BD>(ptrs[pl], above, below, width >> ss_hor, height >> ss_ver);
                    }
                    is_filled = true;
                }

                let x = bx as usize * 4;
                let (dir, variance) = if y_pri_lvl != 0 || uv_pri_lvl != 0 {
                    cdef_find_direction::<BD>(&rows[0], x, bd)
                } else {
                    (0, 0)
                };
                if y_lvl != 0 {
                    let (y_pri_lvl, dir) = if y_pri_lvl != 0 {
                        (adjust_strength(y_pri_lvl, variance), dir)
                    } else {
                        (0, 0)
                    };
                    let strengths = [y_pri_lvl, y_sec_lvl];
                    cdef_filter_block::<BD>(&rows[0], x, ptrs[0] + x, [8, 8], strengths, dir, damping, bd);
                }
                if uv_lvl != 0 {
                    let dir = if uv_pri_lvl != 0 { uv_dir[dir] as usize } else { 0 };
                    let x = x >> ss_hor;
                    let size = [8 >> ss_hor, 8 >> ss_ver];
                    let strengths = [uv_pri_lvl, uv_sec_lvl];
                    for pl in 1..planes {
                        cdef_filter_block::<BD>(&rows[pl], x, ptrs[pl] + x, size, strengths, dir, damping - 1, bd);
                    }
                }
            }
        }
        ptrs[0] += 8 * ptrs[0].pixel_stride::<BD>();
        ptrs[1] += 8 * (ptrs[1].pixel_stride::<BD>() >> ss_ver);
        ptrs[2] += 8 * (ptrs[2].pixel_stride::<BD>() >> ss_ver);
        tc.top_pre_cdef_toggle ^= 1 as c_int;
    }
}
