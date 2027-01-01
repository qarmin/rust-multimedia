//! Inverse PNG filters of a row for `x86_64`. Every pixel needs the one to its left, so Average and Paeth are bound by the
//! latency of that chain.

#![allow(unsafe_code)]

use core::{
    arch::x86_64::{
        __m128i, _mm_add_epi8, _mm_add_epi16, _mm_avg_epu8, _mm_blendv_epi8, _mm_cmpgt_epi16, _mm_cvtsi64_si128,
        _mm_cvtsi128_si64, _mm_loadu_si128, _mm_max_epi16, _mm_min_epi16, _mm_packus_epi16, _mm_set1_epi8,
        _mm_setzero_si128, _mm_shuffle_epi8, _mm_sign_epi16, _mm_slli_si128, _mm_storeu_si128, _mm_sub_epi8,
        _mm_sub_epi16, _mm_unpacklo_epi8, _mm_xor_si128,
    },
    marker::PhantomData,
};

pub(super) const VECTOR: usize = size_of::<__m128i>();

/// A row to restore. All three pointers are good for `len` bytes, `len` is a multiple of the pixel; `filtered` and `out` are
/// the same memory or do not overlap.
pub(super) struct Row<'a> {
    pub(super) filtered: *const u8,
    pub(super) above: *const u8,
    pub(super) out: *mut u8,
    pub(super) len: usize,
    borrowed: PhantomData<&'a mut [u8]>,
}

impl<'a> Row<'a> {
    pub(super) const EMPTY: Self = Self {
        filtered: core::ptr::dangling(),
        above: core::ptr::dangling(),
        out: core::ptr::dangling_mut(),
        len: 0,
        borrowed: PhantomData,
    };

    pub(super) fn in_place(row: &'a mut [u8], above: &'a [u8]) -> Self {
        assert!(above.len() >= row.len());
        let out = row.as_mut_ptr();
        Self {
            filtered: out,
            above: above.as_ptr(),
            out,
            len: row.len(),
            borrowed: PhantomData,
        }
    }

    pub(super) fn apart(filtered: &'a [u8], above: &'a [u8], out: &'a mut [u8]) -> Self {
        assert!(above.len() >= out.len() && filtered.len() == out.len());
        Self {
            filtered: filtered.as_ptr(),
            above: above.as_ptr(),
            out: out.as_mut_ptr(),
            len: out.len(),
            borrowed: PhantomData,
        }
    }
}

/// Bytes moved for a pixel of `BPP` bytes: a whole register load where that reaches into the next pixel.
const fn width(bpp: usize) -> usize {
    bpp.next_power_of_two()
}

/// # Safety
/// `at` is good for `width(BPP)` bytes.
#[inline(always)]
unsafe fn load<const BPP: usize>(at: *const u8) -> __m128i {
    // SAFETY: as promised by the caller; the intrinsic is SSE2.
    unsafe {
        let value = match width(BPP) {
            1 => u64::from(at.read()),
            2 => u64::from(at.cast::<u16>().read_unaligned()),
            4 => u64::from(at.cast::<u32>().read_unaligned()),
            _ => at.cast::<u64>().read_unaligned(),
        };
        _mm_cvtsi64_si128(value.cast_signed())
    }
}

/// # Safety
/// `at` is good for `BPP` bytes.
#[inline(always)]
pub(super) unsafe fn load_exact<const BPP: usize>(at: *const u8) -> __m128i {
    let mut bytes = [0_u8; 8];
    // SAFETY: as promised by the caller; the intrinsic is SSE2.
    unsafe {
        at.copy_to_nonoverlapping(bytes.as_mut_ptr(), BPP);
        _mm_cvtsi64_si128(i64::from_le_bytes(bytes))
    }
}

/// # Safety
/// `at` is good for `width(BPP)` bytes.
#[inline(always)]
unsafe fn store<const BPP: usize>(at: *mut u8, pixel: __m128i) {
    // SAFETY: as promised by the caller; the intrinsic is SSE2.
    unsafe {
        let value = _mm_cvtsi128_si64(pixel).cast_unsigned();
        match width(BPP) {
            1 => at.write(value as u8),
            2 => at.cast::<u16>().write_unaligned(value as u16),
            4 => at.cast::<u32>().write_unaligned(value as u32),
            _ => at.cast::<u64>().write_unaligned(value),
        }
    }
}

/// # Safety
/// `at` is good for `BPP` bytes.
#[inline(always)]
pub(super) unsafe fn store_exact<const BPP: usize>(at: *mut u8, pixel: __m128i) {
    // SAFETY: as promised by the caller; the intrinsic is SSE2.
    unsafe {
        let bytes = _mm_cvtsi128_si64(pixel).to_le_bytes();
        at.copy_from_nonoverlapping(bytes.as_ptr(), BPP);
    }
}

/// Runs `$step` for every pixel. The next filtered pixel is read before this one is written, whose spare bytes may cover it
/// when the row is restored in place.
macro_rules! each_pixel {
    ($row:ident, |$x:ident, $up:ident| $step:expr) => {
        // SAFETY: `i + BPP + width(BPP) <= len` in the first loop and `i + BPP <= len` in the second.
        unsafe {
            debug_assert!($row.len.is_multiple_of(BPP));
            let mut i = 0;
            let mut next = if $row.len == 0 {
                _mm_setzero_si128()
            } else {
                load_exact::<BPP>($row.filtered)
            };
            while i + BPP + width(BPP) <= $row.len {
                let $x = next;
                next = load::<BPP>($row.filtered.add(i + BPP));
                let $up = load::<BPP>($row.above.add(i));
                store::<BPP>($row.out.add(i), $step);
                i += BPP;
            }
            while i < $row.len {
                let $x = next;
                if i + BPP < $row.len {
                    next = load_exact::<BPP>($row.filtered.add(i + BPP));
                }
                let $up = load_exact::<BPP>($row.above.add(i));
                store_exact::<BPP>($row.out.add(i), $step);
                i += BPP;
            }
        }
    };
}

/// Inverse Average. `pavgb` rounds up, the inverted pixels make it round down: `!((a + b) / 2) == avg(!a, !b)`; the left pixel
/// stays inverted, so the chain is two instructions long.
pub(super) fn average<const BPP: usize>(row: &Row) {
    // SAFETY: register-only SSE2 intrinsic.
    let ones = unsafe { _mm_set1_epi8(-1) };
    let mut inverted = ones;
    each_pixel!(row, |x, up| {
        inverted = _mm_sub_epi8(_mm_avg_epu8(inverted, _mm_xor_si128(up, ones)), x);
        _mm_xor_si128(inverted, ones)
    });
}

/// What Paeth expects, with 16-bit lanes and zero high bytes: with `t = 3 * upleft - up - left` the predictor is the larger one of
/// left and up when `t` is not above the smaller one, the smaller one when `t` is not below the larger one, else upleft.
/// `bias` is `3 * upleft - up`, which does not wait for the pixel to the left.
#[inline]
#[target_feature(enable = "sse4.1")]
pub(super) fn paeth_predictor(left: __m128i, up: __m128i, upleft: __m128i, bias: __m128i) -> __m128i {
    let t = _mm_sub_epi16(bias, left);
    let (low, high) = (_mm_min_epi16(left, up), _mm_max_epi16(left, up));
    let low_or_upleft = _mm_blendv_epi8(low, upleft, _mm_cmpgt_epi16(high, t));
    _mm_blendv_epi8(high, low_or_upleft, _mm_cmpgt_epi16(t, low))
}

/// `3 * upleft - up`. `psignw` with -1 only negates, but the compiler cannot look through it: it would reorder separate sums
/// into ones that wait for the left pixel.
#[inline]
#[target_feature(enable = "sse4.1")]
pub(super) fn paeth_bias(up: __m128i, upleft: __m128i) -> __m128i {
    let triple = _mm_add_epi16(_mm_add_epi16(upleft, upleft), upleft);
    _mm_sign_epi16(_mm_sub_epi16(up, triple), _mm_set1_epi8(-1))
}

#[target_feature(enable = "sse4.1")]
pub(super) fn paeth<const BPP: usize>(row: &Row) {
    let zero = _mm_setzero_si128();
    let (mut left, mut upleft) = (zero, zero);
    each_pixel!(row, |x, up| {
        let up = _mm_unpacklo_epi8(up, zero);
        let predictor = paeth_predictor(left, up, upleft, paeth_bias(up, upleft));
        left = _mm_add_epi8(_mm_unpacklo_epi8(x, zero), predictor);
        upleft = up;
        _mm_packus_epi16(left, left)
    });
}

/// Inverse Sub for three bytes per pixel and more: sums over the pixels of a register, and the last one is added to the next.
#[target_feature(enable = "sse4.1")]
pub(super) fn sub<const BPP: usize>(row: &Row) {
    let step = VECTOR - VECTOR % BPP;
    let mut repeat_last = [0_u8; VECTOR];
    for (i, at) in repeat_last.iter_mut().enumerate() {
        *at = (step - BPP + i % BPP) as u8;
    }
    let mut i = 0;
    // SAFETY: a register is read and written only where `i + VECTOR <= len`, the rest are single bytes below `len`.
    unsafe {
        let repeat_last = _mm_loadu_si128(repeat_last.as_ptr().cast());
        let mut carry = _mm_setzero_si128();
        if row.len >= VECTOR {
            let mut next = _mm_loadu_si128(row.filtered.cast());
            loop {
                let is_last = i + step + VECTOR > row.len;
                let mut sum = next;
                if !is_last {
                    next = _mm_loadu_si128(row.filtered.add(i + step).cast());
                }
                sum = match BPP {
                    3 => {
                        sum = _mm_add_epi8(sum, _mm_slli_si128::<3>(sum));
                        sum = _mm_add_epi8(sum, _mm_slli_si128::<6>(sum));
                        _mm_add_epi8(sum, _mm_slli_si128::<12>(sum))
                    }
                    4 => {
                        sum = _mm_add_epi8(sum, _mm_slli_si128::<4>(sum));
                        _mm_add_epi8(sum, _mm_slli_si128::<8>(sum))
                    }
                    6 => _mm_add_epi8(sum, _mm_slli_si128::<6>(sum)),
                    _ => _mm_add_epi8(sum, _mm_slli_si128::<8>(sum)),
                };
                sum = _mm_add_epi8(sum, carry);
                carry = _mm_shuffle_epi8(sum, repeat_last);
                if is_last {
                    let mut bytes = [0_u8; VECTOR];
                    _mm_storeu_si128(bytes.as_mut_ptr().cast(), sum);
                    row.out.add(i).copy_from_nonoverlapping(bytes.as_ptr(), step);
                    i += step;
                    break;
                }
                _mm_storeu_si128(row.out.add(i).cast(), sum);
                i += step;
            }
        }
        while i < row.len {
            let left = if i < BPP { 0 } else { row.out.add(i - BPP).read() };
            row.out.add(i).write(row.filtered.add(i).read().wrapping_add(left));
            i += 1;
        }
    }
}
