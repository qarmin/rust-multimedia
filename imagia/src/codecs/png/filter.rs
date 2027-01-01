//! PNG scanline filters (None, Sub, Up, Average, Paeth), the forward direction.

/// One pixel (3, 4, 6 or 8 bytes) per step in the low lanes of an SSE2 register; SSE2 is part of the `x86_64` baseline, so no detection.
#[cfg(target_arch = "x86_64")]
#[allow(unused_unsafe)]
mod sse2 {
    use core::arch::x86_64::{
        __m128i, _mm_add_epi16, _mm_and_si128, _mm_andnot_si128, _mm_cmpgt_epi16, _mm_cvtsi64_si128, _mm_cvtsi128_si64,
        _mm_max_epi16, _mm_or_si128, _mm_packus_epi16, _mm_set1_epi16, _mm_setzero_si128, _mm_sub_epi16,
        _mm_unpacklo_epi8,
    };

    fn load8(row: &[u8], at: usize) -> __m128i {
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&row[at..at + 8]);
        // SAFETY: register-only SSE2 intrinsic.
        unsafe { _mm_unpacklo_epi8(_mm_cvtsi64_si128(i64::from_le_bytes(bytes)), _mm_setzero_si128()) }
    }

    /// Forward Paeth for any `bpp` from byte `start` on, eight bytes per step; returns the first byte left for the scalar tail.
    pub(super) fn paeth_forward(bpp: usize, start: usize, cur: &[u8], prev: &[u8], out: &mut [u8]) -> usize {
        let mut i = start;
        // SAFETY: register-only SSE2 intrinsics.
        unsafe {
            let zero = _mm_setzero_si128();
            let abs = |v: __m128i| _mm_max_epi16(v, _mm_sub_epi16(zero, v));
            while i >= bpp && i + 8 <= cur.len() {
                let left = load8(cur, i - bpp);
                let up = load8(prev, i);
                let upleft = load8(prev, i - bpp);
                let x = load8(cur, i);
                let pa = abs(_mm_sub_epi16(up, upleft));
                let pb = abs(_mm_sub_epi16(left, upleft));
                let pc = abs(_mm_sub_epi16(_mm_add_epi16(left, up), _mm_add_epi16(upleft, upleft)));
                let not_left = _mm_or_si128(_mm_cmpgt_epi16(pa, pb), _mm_cmpgt_epi16(pa, pc));
                let upleft_wins = _mm_cmpgt_epi16(pb, pc);
                let up_or_upleft = _mm_or_si128(_mm_and_si128(upleft_wins, upleft), _mm_andnot_si128(upleft_wins, up));
                let predictor = _mm_or_si128(_mm_and_si128(not_left, up_or_upleft), _mm_andnot_si128(not_left, left));
                let residual = _mm_and_si128(_mm_sub_epi16(x, predictor), _mm_set1_epi16(0xFF));
                let bytes = _mm_cvtsi128_si64(_mm_packus_epi16(residual, zero)).to_le_bytes();
                out[i..i + 8].copy_from_slice(&bytes);
                i += 8;
            }
        }
        i
    }
}

/// Filters `cur` with `kind` into `out` (same length); the loops index equal-length slices so they auto-vectorise.
pub(super) fn filter(kind: u8, bpp: usize, cur: &[u8], prev: &[u8], out: &mut [u8]) {
    let n = cur.len();
    let (prev, out) = (&prev[..n], &mut out[..n]);
    let head = bpp.min(n);
    match kind {
        // Zipped slices instead of `cur[i - bpp]` indexing, so the loops vectorise whatever `bpp` is.
        0 => out.copy_from_slice(cur),
        1 => {
            out[..head].copy_from_slice(&cur[..head]);
            for ((o, &c), &left) in out[head..].iter_mut().zip(&cur[head..]).zip(&cur[..n - head]) {
                *o = c.wrapping_sub(left);
            }
        }
        2 => {
            for ((o, &c), &up) in out.iter_mut().zip(cur).zip(prev) {
                *o = c.wrapping_sub(up);
            }
        }
        3 => {
            for ((o, &c), &up) in out[..head].iter_mut().zip(&cur[..head]).zip(&prev[..head]) {
                *o = c.wrapping_sub(up / 2);
            }
            let rest = out[head..].iter_mut().zip(&cur[head..]).zip(&prev[head..]);
            for (((o, &c), &up), &left) in rest.zip(&cur[..n - head]) {
                *o = c.wrapping_sub(left.midpoint(up));
            }
        }
        _ => {
            for i in 0..head {
                out[i] = cur[i].wrapping_sub(prev[i]);
            }
            #[cfg(target_arch = "x86_64")]
            let start = sse2::paeth_forward(bpp, head, cur, prev, out);
            #[cfg(not(target_arch = "x86_64"))]
            let start = head;
            for i in start..n {
                out[i] = cur[i].wrapping_sub(paeth_select(cur[i - bpp], prev[i], prev[i - bpp]));
            }
        }
    }
}

/// `paeth` without branches, so loops over it vectorise.
#[inline(always)]
pub(super) fn paeth_select(a: u8, b: u8, c: u8) -> u8 {
    let (a16, b16, c16) = (i16::from(a), i16::from(b), i16::from(c));
    let pa = (b16 - c16).abs();
    let pb = (a16 - c16).abs();
    let pc = (a16 + b16 - 2 * c16).abs();
    let nearer = if pb < pa { b } else { a };
    if pc < pa.min(pb) { c } else { nearer }
}

#[inline(always)]
fn cost(residual: u8) -> u32 {
    u32::from((residual as i8).unsigned_abs())
}

/// Sum of absolute residuals of every filter kind, computed without storing the filtered row.
fn costs(bpp: usize, cur: &[u8], prev: &[u8]) -> [u32; 5] {
    let n = cur.len();
    let prev = &prev[..n];
    let head = bpp.min(n);
    let (cur_head, cur_tail) = cur.split_at(head);
    let (prev_head, prev_tail) = prev.split_at(head);
    let left = &cur[..n - head];
    let upleft = &prev[..n - head];

    let none: u32 = cur.iter().map(|&x| cost(x)).sum();
    let sub: u32 = cur_head.iter().map(|&x| cost(x)).sum::<u32>()
        + cur_tail
            .iter()
            .zip(left)
            .map(|(&x, &a)| cost(x.wrapping_sub(a)))
            .sum::<u32>();
    let up: u32 = cur.iter().zip(prev).map(|(&x, &b)| cost(x.wrapping_sub(b))).sum();
    let average: u32 = cur_head
        .iter()
        .zip(prev_head)
        .map(|(&x, &b)| cost(x.wrapping_sub(b / 2)))
        .sum::<u32>()
        + cur_tail
            .iter()
            .zip(prev_tail)
            .zip(left)
            .map(|((&x, &b), &a)| cost(x.wrapping_sub(a.midpoint(b))))
            .sum::<u32>();
    let paeth: u32 = cur_head
        .iter()
        .zip(prev_head)
        .map(|(&x, &b)| cost(x.wrapping_sub(b)))
        .sum::<u32>()
        + cur_tail
            .iter()
            .zip(prev_tail)
            .zip(left.iter().zip(upleft))
            .map(|((&x, &b), (&a, &c))| cost(x.wrapping_sub(paeth_select(a, b, c))))
            .sum::<u32>();
    [none, sub, up, average, paeth]
}

/// Picks the filter with the smallest sum of absolute residuals (the usual heuristic) and writes it to `out`.
pub(super) fn filter_best(bpp: usize, cur: &[u8], prev: &[u8], out: &mut [u8]) -> u8 {
    let costs = costs(bpp, cur, prev);
    let mut best = 0;
    for kind in 1..5 {
        if costs[kind] < costs[best] {
            best = kind;
        }
    }
    filter(best as u8, bpp, cur, prev, out);
    best as u8
}

#[cfg(test)]
mod tests {
    use super::{
        super::unfilter::{paeth, unfilter},
        *,
    };

    #[test]
    fn branchless_paeth_matches_for_every_input() {
        for a in 0..=255u8 {
            for b in 0..=255u8 {
                for c in 0..=255u8 {
                    assert_eq!(paeth_select(a, b, c), paeth(a, b, c), "{a} {b} {c}");
                }
            }
        }
    }

    fn reference_filter(kind: u8, bpp: usize, cur: &[u8], prev: &[u8]) -> Vec<u8> {
        (0..cur.len())
            .map(|i| {
                let left = if i >= bpp { cur[i - bpp] } else { 0 };
                let upleft = if i >= bpp { prev[i - bpp] } else { 0 };
                let predictor = match kind {
                    0 => 0,
                    1 => left,
                    2 => prev[i],
                    3 => u16::midpoint(u16::from(left), u16::from(prev[i])) as u8,
                    _ => paeth(left, prev[i], upleft),
                };
                cur[i].wrapping_sub(predictor)
            })
            .collect()
    }

    #[test]
    fn filters_match_the_straightforward_definition_for_short_rows() {
        for len in [0usize, 1, 2, 3, 5, 8, 9, 31, 64, 67] {
            let prev: Vec<u8> = (0..len as u32).map(|i| (i * 53 % 251) as u8).collect();
            let cur: Vec<u8> = (0..len as u32).map(|i| (i * 97 % 241) as u8).collect();
            for bpp in [1, 2, 3, 4, 6, 8] {
                for kind in 0..5 {
                    let mut out = vec![0; len];
                    filter(kind, bpp, &cur, &prev, &mut out);
                    assert_eq!(
                        out,
                        reference_filter(kind, bpp, &cur, &prev),
                        "kind {kind} bpp {bpp} len {len}"
                    );
                    assert!(unfilter(kind, bpp, &mut out, &prev));
                    assert_eq!(out, cur, "round trip kind {kind} bpp {bpp} len {len}");
                }
            }
        }
    }

    #[test]
    fn every_filter_round_trips() {
        let prev: Vec<u8> = (0..37u32).map(|i| (i * 53 % 251) as u8).collect();
        let cur: Vec<u8> = (0..37u32).map(|i| (i * 97 % 241) as u8).collect();
        for bpp in [1, 2, 3, 4, 6, 8] {
            for kind in 0..5 {
                let mut filtered = vec![0; cur.len()];
                filter(kind, bpp, &cur, &prev, &mut filtered);
                assert!(unfilter(kind, bpp, &mut filtered, &prev));
                assert_eq!(filtered, cur, "filter {kind} bpp {bpp}");
            }
        }
    }
}
