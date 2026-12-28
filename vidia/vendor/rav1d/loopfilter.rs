#![deny(unsafe_op_in_unsafe_fn)]

use std::cmp;
use std::ffi::c_int;

use crate::decoders::av1::rav1d::libc::ptrdiff_t;
use strum::FromRepr;

use crate::decoders::av1::rav1d::align::{Align16, AlignedVec2};
use crate::decoders::av1::rav1d::cpu::CpuFlags;
use crate::decoders::av1::rav1d::disjoint_mut::DisjointMut;
use crate::decoders::av1::rav1d::ffi_safe::FFISafe;
#[cfg(all(
    any(),
    not(any(target_arch = "riscv64", target_arch = "riscv32"))
))]
use crate::decoders::av1::rav1d::include::common::bitdepth::bd_fn;
use crate::decoders::av1::rav1d::include::common::bitdepth::{AsPrimitive, BitDepth, DynPixel};
use crate::decoders::av1::rav1d::include::common::intops::iclip;
use crate::decoders::av1::rav1d::include::dav1d::picture::{
    FFISafeRav1dPictureDataComponentOffset, Rav1dPictureDataComponentOffset,
};
use crate::decoders::av1::rav1d::internal::Rav1dFrameData;
use crate::decoders::av1::rav1d::lf_mask::Av1FilterLUT;
use crate::decoders::av1::rav1d::strided::Strided as _;
use crate::decoders::av1::rav1d::with_offset::WithOffset;
use crate::decoders::av1::rav1d::wrap_fn_ptr::wrap_fn_ptr;

wrap_fn_ptr!(pub unsafe extern "C-unwind" fn loopfilter_sb(
    dst_ptr: *mut DynPixel,
    stride: ptrdiff_t,
    mask: &[u32; 3],
    lvl_ptr: *const [u8; 4],
    b4_stride: ptrdiff_t,
    lut: &Align16<Av1FilterLUT>,
    w: c_int,
    bitdepth_max: c_int,
    _dst: FFISafeRav1dPictureDataComponentOffset,
    _lvl: WithOffset<*const FFISafe<DisjointMut<AlignedVec2<u8>>>>,
) -> ());

impl loopfilter_sb::Fn {
    pub fn call<BD: BitDepth>(
        &self,
        f: &Rav1dFrameData,
        dst: Rav1dPictureDataComponentOffset,
        mask: &[u32; 3],
        lvl: WithOffset<&DisjointMut<AlignedVec2<u8>>>,
        w: usize,
    ) {
        let dst_ptr = dst.as_mut_ptr::<BD>().cast();
        let stride = dst.stride();
        assert!(lvl.offset <= lvl.data.len());
        // SAFETY: `lvl.offset` is in bounds, just checked above.
        let lvl_ptr = unsafe { lvl.data.as_mut_ptr().add(lvl.offset) };
        let lvl_ptr = lvl_ptr.cast::<[u8; 4]>();
        let b4_stride = f.b4_stride;
        let lut = &f.lf.lim_lut;
        let w = w as c_int;
        let bd = f.bitdepth_max;
        let dst = dst.into_ffi_safe();
        let lvl = lvl.into_ffi_safe();
        // SAFETY: Fallback `fn loop_filter_sb128_rust` is safe; asm is supposed to do the same.
        unsafe {
            self.get()(
                dst_ptr, stride, mask, lvl_ptr, b4_stride, lut, w, bd, dst, lvl,
            )
        }
    }

    const fn default<BD: BitDepth, const HV: usize, const YUV: usize>() -> Self {
        Self::new(loop_filter_sb128_c_erased::<BD, { HV }, { YUV }>)
    }
}

pub struct LoopFilterHVDSPContext {
    pub h: loopfilter_sb::Fn,
    pub v: loopfilter_sb::Fn,
}

pub struct LoopFilterYUVDSPContext {
    pub y: LoopFilterHVDSPContext,
    pub uv: LoopFilterHVDSPContext,
}

pub struct Rav1dLoopFilterDSPContext {
    pub loop_filter_sb: LoopFilterYUVDSPContext,
}

/// Samples along an edge that share their limits.
const LANES: usize = 4;
/// The most samples that a filter reads on each side of an edge.
const MAX_REACH: usize = 7;

/// One sample position across the edge for each place along it.
type Lanes = [i32; LANES];

#[inline(always)]
fn select(mask: Lanes, yes: Lanes, no: Lanes) -> Lanes {
    let mut result = no;
    for n in 0..LANES {
        result[n] = yes[n] & mask[n] | no[n] & !mask[n];
    }
    result
}

/// -1 where all samples differ by at most `limit` from those they are paired with, 0 elsewhere.
#[inline(always)]
fn within<const N: usize>(pairs: [(Lanes, Lanes); N], limit: i32) -> Lanes {
    let mut mask = [-1; LANES];
    for (a, b) in pairs {
        for n in 0..LANES {
            mask[n] &= -(((a[n] - b[n]).abs() <= limit) as i32);
        }
    }
    mask
}

/// Average of samples `N` positions apart from each other, which are counted from the end of the filter's reach.
#[inline(always)]
fn weighted<const N: usize>(samples: &[Lanes; 2 * MAX_REACH], places: [usize; N]) -> Lanes {
    let mut sum = [N as i32 / 2; LANES];
    for place in places {
        for n in 0..LANES {
            sum[n] += samples[place][n];
        }
    }
    sum.map(|sum| sum >> N.ilog2())
}

/// Filters four samples along an edge with `WD` / 2 samples on each side (`WD` 16 reads 7).
#[inline(always)]
fn loop_filter<BD: BitDepth, const HV: usize, const WD: usize>(
    dst: Rav1dPictureDataComponentOffset,
    e: u8,
    i: u8,
    h: u8,
    bd: BD,
) {
    let bitdepth_min_8 = bd.bitdepth() - 8;
    let [f, e, i, h] = [1, e, i, h].map(|n| (n as i32) << bitdepth_min_8);
    let stride = dst.pixel_stride::<BD>();
    let is_across_rows = HV == self::HV::V as usize;
    let reach = if WD == 16 { MAX_REACH } else { WD / 2 };

    // q0 lies at `MAX_REACH`, p0 in front of it
    let mut samples = [[0; LANES]; 2 * MAX_REACH];
    if is_across_rows {
        for k in 0..2 * reach {
            let row = (dst + (k as isize - reach as isize) * stride).slice::<BD>(LANES);
            if let Some(row) = row.first_chunk::<LANES>() {
                for n in 0..LANES {
                    samples[MAX_REACH - reach + k][n] = row[n].as_::<i32>();
                }
            }
        }
    } else {
        for n in 0..LANES {
            let row = (dst + (n as isize * stride) - reach).slice::<BD>(2 * reach);
            let samples = &mut samples[MAX_REACH - reach..][..2 * reach];
            for (sample, pixel) in samples.iter_mut().zip(&*row) {
                sample[n] = (*pixel).as_::<i32>();
            }
        }
    }
    let [p6, p5, p4, p3, p2, p1, p0, q0, q1, q2, q3, q4, q5, q6] = samples;

    let mut fm = within([(p1, p0), (q1, q0)], i);
    for n in 0..LANES {
        fm[n] &= -(((p0[n] - q0[n]).abs() * 2 + ((p1[n] - q1[n]).abs() >> 1) <= e) as i32);
    }
    if WD > 4 {
        fm = select(fm, within([(p2, p1), (q2, q1)], i), fm);
    }
    if WD > 6 {
        fm = select(fm, within([(p3, p2), (q3, q2)], i), fm);
    }
    if fm == [0; LANES] {
        return;
    }
    let mut flat8in = [0; LANES];
    if WD >= 6 {
        flat8in = select(fm, within([(p2, p0), (p1, p0), (q1, q0), (q2, q0)], f), fm);
    }
    if WD >= 8 {
        flat8in = select(flat8in, within([(p3, p0), (q3, q0)], f), flat8in);
    }
    let mut flat8out = [0; LANES];
    if WD >= 16 {
        let near = within(
            [(p6, p0), (p5, p0), (p4, p0), (q4, q0), (q5, q0), (q6, q0)],
            f,
        );
        flat8out = select(flat8in, near, flat8in);
    }

    let mut out = samples;
    let mut changed = 0;
    if flat8in != fm {
        let hev = within([(p1, p0), (q1, q0)], h);
        let (low, high) = (-128 << bitdepth_min_8, (128 << bitdepth_min_8) - 1);
        let max = bd.bitdepth_max().as_::<i32>();
        for n in 0..LANES {
            let hev = !hev[n];
            let mask = fm[n];
            let f = (p1[n] - q1[n]).max(low).min(high) & hev;
            let f = (3 * (q0[n] - p0[n]) + f).max(low).min(high);
            let f1 = (f + 4).min(high) >> 3;
            let f2 = (f + 3).min(high) >> 3;
            let f3 = (f1 + 1 >> 1) & !hev;
            let results = [p1[n] + f3, p0[n] + f2, q0[n] - f1, q1[n] - f3];
            for (k, result) in results.into_iter().enumerate() {
                let out = &mut out[MAX_REACH - 2 + k][n];
                *out = result.max(0).min(max) & mask | *out & !mask;
            }
        }
        changed = 2;
    }
    if WD >= 6 && flat8in != [0; LANES] {
        if WD == 6 {
            // p2 lies at 4 and q2 at 9
            let results = [
                weighted(&samples, [4, 4, 4, 5, 5, 6, 6, 7]),
                weighted(&samples, [4, 5, 5, 6, 6, 7, 7, 8]),
                weighted(&samples, [5, 6, 6, 7, 7, 8, 8, 9]),
                weighted(&samples, [6, 7, 7, 8, 8, 9, 9, 9]),
            ];
            for (k, result) in results.into_iter().enumerate() {
                out[MAX_REACH - 2 + k] = select(flat8in, result, out[MAX_REACH - 2 + k]);
            }
            changed = 2;
        } else {
            // p3 lies at 3 and q3 at 10
            let results = [
                weighted(&samples, [3, 3, 3, 4, 4, 5, 6, 7]),
                weighted(&samples, [3, 3, 4, 5, 5, 6, 7, 8]),
                weighted(&samples, [3, 4, 5, 6, 6, 7, 8, 9]),
                weighted(&samples, [4, 5, 6, 7, 7, 8, 9, 10]),
                weighted(&samples, [5, 6, 7, 8, 8, 9, 10, 10]),
                weighted(&samples, [6, 7, 8, 9, 9, 10, 10, 10]),
            ];
            for (k, result) in results.into_iter().enumerate() {
                out[MAX_REACH - 3 + k] = select(flat8in, result, out[MAX_REACH - 3 + k]);
            }
            changed = 3;
        }
    }
    if WD == 16 && flat8out != [0; LANES] {
        let results = [
            weighted(&samples, [0, 0, 0, 0, 0, 0, 0, 1, 1, 2, 2, 3, 4, 5, 6, 7]),
            weighted(&samples, [0, 0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 5, 6, 7, 8]),
            weighted(&samples, [0, 0, 0, 0, 1, 2, 2, 3, 3, 4, 4, 5, 6, 7, 8, 9]),
            weighted(&samples, [0, 0, 0, 1, 2, 3, 3, 4, 4, 5, 5, 6, 7, 8, 9, 10]),
            weighted(&samples, [0, 0, 1, 2, 3, 4, 4, 5, 5, 6, 6, 7, 8, 9, 10, 11]),
            weighted(&samples, [0, 1, 2, 3, 4, 5, 5, 6, 6, 7, 7, 8, 9, 10, 11, 12]),
            weighted(&samples, [1, 2, 3, 4, 5, 6, 6, 7, 7, 8, 8, 9, 10, 11, 12, 13]),
            weighted(&samples, [2, 3, 4, 5, 6, 7, 7, 8, 8, 9, 9, 10, 11, 12, 13, 13]),
            weighted(&samples, [3, 4, 5, 6, 7, 8, 8, 9, 9, 10, 10, 11, 12, 13, 13, 13]),
            weighted(&samples, [4, 5, 6, 7, 8, 9, 9, 10, 10, 11, 11, 12, 13, 13, 13, 13]),
            weighted(&samples, [5, 6, 7, 8, 9, 10, 10, 11, 11, 12, 12, 13, 13, 13, 13, 13]),
            weighted(&samples, [6, 7, 8, 9, 10, 11, 11, 12, 12, 13, 13, 13, 13, 13, 13, 13]),
        ];
        for (k, result) in results.into_iter().enumerate() {
            out[1 + k] = select(flat8out, result, out[1 + k]);
        }
        changed = 6;
    }

    if is_across_rows {
        for k in 0..2 * changed {
            let mut row = (dst + (k as isize - changed as isize) * stride).slice_mut::<BD>(LANES);
            if let Some(row) = row.first_chunk_mut::<LANES>() {
                for n in 0..LANES {
                    row[n] = out[MAX_REACH - changed + k][n].as_::<BD::Pixel>();
                }
            }
        }
    } else {
        for n in 0..LANES {
            let mut row = (dst + (n as isize * stride) - changed).slice_mut::<BD>(2 * changed);
            let out = &out[MAX_REACH - changed..][..2 * changed];
            for (pixel, out) in row.iter_mut().zip(out) {
                *pixel = out[n].as_::<BD::Pixel>();
            }
        }
    }
}

#[derive(FromRepr)]
enum HV {
    H,
    V,
}

#[derive(FromRepr)]
enum YUV {
    Y,
    UV,
}

fn loop_filter_sb128_rust<BD: BitDepth, const HV: usize, const YUV: usize>(
    dst: Rav1dPictureDataComponentOffset,
    vmask: &[u32; 3],
    lvl: WithOffset<&DisjointMut<AlignedVec2<u8>>>,
    b4_stride: usize,
    lut: &Align16<Av1FilterLUT>,
    bd: BD,
) {
    with_avx2!(loop_filter_sb128_lanes::<BD, const HV, const YUV>(
        dst: Rav1dPictureDataComponentOffset,
        vmask: &[u32; 3],
        lvl: WithOffset<&DisjointMut<AlignedVec2<u8>>>,
        b4_stride: usize,
        lut: &Align16<Av1FilterLUT>,
        bd: BD,
    ))
}

#[inline(always)]
fn loop_filter_sb128_lanes<BD: BitDepth, const HV: usize, const YUV: usize>(
    mut dst: Rav1dPictureDataComponentOffset,
    vmask: &[u32; 3],
    mut lvl: WithOffset<&DisjointMut<AlignedVec2<u8>>>,
    b4_stride: usize,
    lut: &Align16<Av1FilterLUT>,
    bd: BD,
) {
    let hv = HV::from_repr(HV).unwrap();
    let yuv = YUV::from_repr(YUV).unwrap();

    let stride = dst.pixel_stride::<BD>();
    let stridea = match hv {
        HV::H => stride,
        HV::V => 1,
    };
    let (b4_stridea, b4_strideb) = match hv {
        HV::H => (b4_stride, 1),
        HV::V => (1, b4_stride),
    };

    let vm = match yuv {
        YUV::Y => vmask[0] | vmask[1] | vmask[2],
        YUV::UV => vmask[0] | vmask[1],
    };
    let mut xy = 1u32;
    while vm & !xy.wrapping_sub(1) != 0 {
        'block: {
            if vm & xy == 0 {
                break 'block;
            }
            let l = *lvl.data.index(lvl.offset);
            let l = if l != 0 {
                l
            } else {
                let lvl = lvl - 4 * b4_strideb;
                *lvl.data.index(lvl.offset)
            };
            if l == 0 {
                break 'block;
            }
            let h = l >> 4;
            let e = lut.0.e[l as usize];
            let i = lut.0.i[l as usize];
            match yuv {
                YUV::Y if vmask[2] & xy != 0 => loop_filter::<BD, { HV }, 16>(dst, e, i, h, bd),
                YUV::Y if vmask[1] & xy != 0 => loop_filter::<BD, { HV }, 8>(dst, e, i, h, bd),
                YUV::UV if vmask[1] & xy != 0 => loop_filter::<BD, { HV }, 6>(dst, e, i, h, bd),
                _ => loop_filter::<BD, { HV }, 4>(dst, e, i, h, bd),
            }
        }
        xy <<= 1;
        dst += 4 * stridea;
        lvl += 4 * b4_stridea;
    }
}

/// # Safety
///
/// Must be called by [`loopfilter_sb::Fn::call`].
#[deny(unsafe_op_in_unsafe_fn)]
unsafe extern "C-unwind" fn loop_filter_sb128_c_erased<BD: BitDepth, const HV: usize, const YUV: usize>(
    _dst_ptr: *mut DynPixel,
    _stride: ptrdiff_t,
    vmask: &[u32; 3],
    _lvl_ptr: *const [u8; 4],
    b4_stride: isize,
    lut: &Align16<Av1FilterLUT>,
    _wh: c_int,
    bitdepth_max: c_int,
    dst: FFISafeRav1dPictureDataComponentOffset,
    lvl: WithOffset<*const FFISafe<DisjointMut<AlignedVec2<u8>>>>,
) {
    // SAFETY: Was passed as `WithOffset::into_ffi_safe(_)` in `loopfilter_sb::Fn::call`.
    let dst = unsafe { FFISafe::from_with_offset(dst) };
    // SAFETY: Was passed as `WithOffset::into_ffi_safe(_)` in `loopfilter_sb::Fn::call`.
    let lvl = unsafe { FFISafe::from_with_offset(lvl) };
    let b4_stride = b4_stride as usize;
    let bd = BD::from_c(bitdepth_max);
    loop_filter_sb128_rust::<BD, { HV }, { YUV }>(dst, vmask, lvl, b4_stride, lut, bd)
}

impl Rav1dLoopFilterDSPContext {
    pub const fn default<BD: BitDepth>() -> Self {
        use HV::*;
        use YUV::*;
        Self {
            loop_filter_sb: LoopFilterYUVDSPContext {
                y: LoopFilterHVDSPContext {
                    h: loopfilter_sb::Fn::default::<BD, { H as _ }, { Y as _ }>(),
                    v: loopfilter_sb::Fn::default::<BD, { V as _ }, { Y as _ }>(),
                },
                uv: LoopFilterHVDSPContext {
                    h: loopfilter_sb::Fn::default::<BD, { H as _ }, { UV as _ }>(),
                    v: loopfilter_sb::Fn::default::<BD, { V as _ }, { UV as _ }>(),
                },
            },
        }
    }

    #[cfg(all(any(), any(target_arch = "x86", target_arch = "x86_64")))]
    #[inline(always)]
    const fn init_x86<BD: BitDepth>(mut self, flags: CpuFlags) -> Self {
        if !flags.contains(CpuFlags::SSSE3) {
            return self;
        }

        self.loop_filter_sb.y.h = bd_fn!(loopfilter_sb::decl_fn, BD, lpf_h_sb_y, ssse3);
        self.loop_filter_sb.y.v = bd_fn!(loopfilter_sb::decl_fn, BD, lpf_v_sb_y, ssse3);
        self.loop_filter_sb.uv.h = bd_fn!(loopfilter_sb::decl_fn, BD, lpf_h_sb_uv, ssse3);
        self.loop_filter_sb.uv.v = bd_fn!(loopfilter_sb::decl_fn, BD, lpf_v_sb_uv, ssse3);

        #[cfg(target_arch = "x86_64")]
        {
            if !flags.contains(CpuFlags::AVX2) {
                return self;
            }

            self.loop_filter_sb.y.h = bd_fn!(loopfilter_sb::decl_fn, BD, lpf_h_sb_y, avx2);
            self.loop_filter_sb.y.v = bd_fn!(loopfilter_sb::decl_fn, BD, lpf_v_sb_y, avx2);
            self.loop_filter_sb.uv.h = bd_fn!(loopfilter_sb::decl_fn, BD, lpf_h_sb_uv, avx2);
            self.loop_filter_sb.uv.v = bd_fn!(loopfilter_sb::decl_fn, BD, lpf_v_sb_uv, avx2);

            if !flags.contains(CpuFlags::AVX512ICL) {
                return self;
            }

            self.loop_filter_sb.y.v = bd_fn!(loopfilter_sb::decl_fn, BD, lpf_v_sb_y, avx512icl);
            self.loop_filter_sb.uv.v = bd_fn!(loopfilter_sb::decl_fn, BD, lpf_v_sb_uv, avx512icl);

            if !flags.contains(CpuFlags::SLOW_GATHER) {
                self.loop_filter_sb.y.h = bd_fn!(loopfilter_sb::decl_fn, BD, lpf_h_sb_y, avx512icl);
                self.loop_filter_sb.uv.h =
                    bd_fn!(loopfilter_sb::decl_fn, BD, lpf_h_sb_uv, avx512icl);
            }
        }

        self
    }

    #[cfg(all(any(), any(target_arch = "arm", target_arch = "aarch64")))]
    #[inline(always)]
    const fn init_arm<BD: BitDepth>(mut self, flags: CpuFlags) -> Self {
        if !flags.contains(CpuFlags::NEON) {
            return self;
        }

        self.loop_filter_sb.y.h = bd_fn!(loopfilter_sb::decl_fn, BD, lpf_h_sb_y, neon);
        self.loop_filter_sb.y.v = bd_fn!(loopfilter_sb::decl_fn, BD, lpf_v_sb_y, neon);
        self.loop_filter_sb.uv.h = bd_fn!(loopfilter_sb::decl_fn, BD, lpf_h_sb_uv, neon);
        self.loop_filter_sb.uv.v = bd_fn!(loopfilter_sb::decl_fn, BD, lpf_v_sb_uv, neon);

        self
    }

    #[inline(always)]
    const fn init<BD: BitDepth>(self, flags: CpuFlags) -> Self {
        #[cfg(any())]
        {
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            {
                return self.init_x86::<BD>(flags);
            }
            #[cfg(any(target_arch = "arm", target_arch = "aarch64"))]
            {
                return self.init_arm::<BD>(flags);
            }
        }

        #[allow(unreachable_code)] // Reachable on some #[cfg]s.
        {
            let _ = flags;
            self
        }
    }

    pub const fn new<BD: BitDepth>(flags: CpuFlags) -> Self {
        Self::default::<BD>().init::<BD>(flags)
    }
}
