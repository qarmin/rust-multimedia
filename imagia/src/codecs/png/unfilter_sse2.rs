//! The inverse filters for `x86_64` without SSE4.1: a pixel of 3, 4, 6 or 8 bytes per step in the low lanes of a register. SSE2
//! is part of the baseline, so no detection.

#![allow(unsafe_code, unused_unsafe)]

use core::arch::x86_64::{
    __m128i, _mm_add_epi8, _mm_add_epi16, _mm_and_si128, _mm_andnot_si128, _mm_cmpgt_epi16, _mm_cvtsi64_si128,
    _mm_cvtsi128_si64, _mm_loadu_si128, _mm_max_epi16, _mm_or_si128, _mm_packus_epi16, _mm_set1_epi8, _mm_set1_epi16,
    _mm_setzero_si128, _mm_slli_si128, _mm_storeu_si128, _mm_sub_epi16, _mm_unpacklo_epi8,
};

fn load<const BPP: usize>(row: &[u8], at: usize) -> __m128i {
    let mut bytes = [0u8; 8];
    bytes[..BPP].copy_from_slice(&row[at..at + BPP]);
    // SAFETY: register-only SSE2 intrinsic.
    unsafe { _mm_cvtsi64_si128(i64::from_le_bytes(bytes)) }
}

fn store<const BPP: usize>(row: &mut [u8], at: usize, value: __m128i) {
    // SAFETY: register-only SSE2 intrinsic.
    let bytes = unsafe { _mm_cvtsi128_si64(value) }.to_le_bytes();
    row[at..at + BPP].copy_from_slice(&bytes[..BPP]);
}

/// Widens the low eight bytes to 16-bit lanes.
fn widen(value: __m128i) -> __m128i {
    // SAFETY: register-only SSE2 intrinsic.
    unsafe { _mm_unpacklo_epi8(value, _mm_setzero_si128()) }
}

/// `cur.len()` must be a multiple of `bpp` (3, 4, 6 or 8).
pub(super) fn sub<const BPP: usize>(cur: &mut [u8]) {
    // SAFETY: register-only SSE2 intrinsics.
    unsafe {
        let mut left = _mm_setzero_si128();
        let mut i = 0;
        while i + BPP <= cur.len() {
            left = _mm_add_epi8(load::<BPP>(cur, i), left);
            store::<BPP>(cur, i, left);
            i += BPP;
        }
    }
}

/// Inverse Sub for one and two bytes per pixel: in-register prefix sum over 16 bytes, the last pixel carries into the next chunk.
pub(super) fn sub_narrow(bpp: usize, cur: &mut [u8]) {
    let mut i = 0;
    // SAFETY: register-only SSE2 intrinsics; the unaligned load and store stay inside `cur[i..i + 16]`.
    unsafe {
        let mut carry = _mm_setzero_si128();
        while i + 16 <= cur.len() {
            let mut v = _mm_loadu_si128(cur[i..i + 16].as_ptr().cast());
            if bpp == 1 {
                v = _mm_add_epi8(v, _mm_slli_si128::<1>(v));
            }
            v = _mm_add_epi8(v, _mm_slli_si128::<2>(v));
            v = _mm_add_epi8(v, _mm_slli_si128::<4>(v));
            v = _mm_add_epi8(v, _mm_slli_si128::<8>(v));
            v = _mm_add_epi8(v, carry);
            _mm_storeu_si128(cur[i..i + 16].as_mut_ptr().cast(), v);
            carry = if bpp == 1 {
                _mm_set1_epi8(cur[i + 15] as i8)
            } else {
                _mm_set1_epi16(i16::from_le_bytes([cur[i + 14], cur[i + 15]]))
            };
            i += 16;
        }
    }
    for j in i.max(bpp)..cur.len() {
        cur[j] = cur[j].wrapping_add(cur[j - bpp]);
    }
}

/// `cur.len()` must be a multiple of `bpp` (3, 4, 6 or 8), `prev` at least as long.
pub(super) fn paeth<const BPP: usize>(cur: &mut [u8], prev: &[u8]) {
    // SAFETY: register-only SSE2 intrinsics.
    unsafe {
        let zero = _mm_setzero_si128();
        let low_byte = _mm_set1_epi16(0xFF);
        let abs = |v: __m128i| _mm_max_epi16(v, _mm_sub_epi16(zero, v));
        let mut left = zero;
        let mut upleft = zero;
        let mut i = 0;
        while i + BPP <= cur.len() {
            let up = widen(load::<BPP>(prev, i));
            let x = widen(load::<BPP>(cur, i));
            let pa = abs(_mm_sub_epi16(up, upleft));
            let pb = abs(_mm_sub_epi16(left, upleft));
            let pc = abs(_mm_sub_epi16(_mm_add_epi16(left, up), _mm_add_epi16(upleft, upleft)));
            let not_left = _mm_or_si128(_mm_cmpgt_epi16(pa, pb), _mm_cmpgt_epi16(pa, pc));
            let upleft_wins = _mm_cmpgt_epi16(pb, pc);
            let up_or_upleft = _mm_or_si128(_mm_and_si128(upleft_wins, upleft), _mm_andnot_si128(upleft_wins, up));
            let predictor = _mm_or_si128(_mm_and_si128(not_left, up_or_upleft), _mm_andnot_si128(not_left, left));
            left = _mm_and_si128(_mm_add_epi16(x, predictor), low_byte);
            store::<BPP>(cur, i, _mm_packus_epi16(left, zero));
            upleft = up;
            i += BPP;
        }
    }
}
