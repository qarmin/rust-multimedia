//! The scan of the baseline encoder with the standard Huffman tables for AVX2, the mode almost every JPEG is
//! written in. It writes the bytes of the general loop in `encode_impl`, but transforms two neighbouring blocks at
//! once (one in each 128-bit lane, so nothing crosses the lanes) and leaves the coefficients in natural order: the
//! Huffman coder visits only the non-zero ones, through a mask in zigzag order.

#![allow(unsafe_code)]

use core::arch::x86_64::{
    __m256i, _mm_and_si128, _mm_cmpeq_epi8, _mm_loadu_si128, _mm_movemask_epi8, _mm_set_epi64x, _mm_setzero_si128,
    _mm_shuffle_epi8, _mm256_abs_epi16, _mm256_add_epi16, _mm256_add_epi32, _mm256_broadcastsi128_si256,
    _mm256_cmpeq_epi8, _mm256_cvtepu8_epi16, _mm256_extract_epi16, _mm256_loadu_si256, _mm256_madd_epi16,
    _mm256_movemask_epi8, _mm256_mulhi_epu16, _mm256_or_si256, _mm256_packs_epi16, _mm256_packs_epi32,
    _mm256_set1_epi16, _mm256_set1_epi32, _mm256_setzero_si256, _mm256_shuffle_epi8, _mm256_sign_epi16,
    _mm256_slli_epi16, _mm256_srai_epi16, _mm256_srai_epi32, _mm256_storeu_si256, _mm256_sub_epi16,
    _mm256_unpackhi_epi16, _mm256_unpackhi_epi32, _mm256_unpackhi_epi64, _mm256_unpacklo_epi16, _mm256_unpacklo_epi32,
    _mm256_unpacklo_epi64,
};

use super::{BitWriter, Component, Divisors, Geometry, HuffmanCodes, NATURAL_ORDER, fill_strip, nbits};
use crate::prelude::*;

/// MCUs transformed before they are coded; even, so that every row of blocks starts at a whole pair.
const MCUS: usize = 8;
/// Pairs of blocks in `MCUS` MCUs of 4:2:0: 16 of luma and 4 of each chroma.
const MAX_PAIRS: usize = MCUS * 3;
const MAX_BLOCKS_PER_MCU: usize = 6;
/// The standard AC symbol of 16 zeros, and the one that ends a block.
const ZEROS_16: usize = 0xF0;
const END_OF_BLOCK: usize = 0x00;

/// Quantised coefficients of two blocks: row r of block b is at `16 * r + 8 * b`.
#[repr(align(32))]
#[derive(Clone, Copy)]
struct Pair {
    coefs: [i16; 128],
    /// Bit k is set when the coefficient at zigzag position k is not zero; nothing reads bit 0.
    nonzero: [u64; 2],
}

/// Place in `Pair::coefs` of a zigzag position of block 0 and of block 1.
const PLACE: [[u8; 64]; 2] = {
    let mut place = [[0; 64]; 2];
    let mut k = 0;
    while k < 64 {
        place[0][k] = (NATURAL_ORDER[k] / 8 * 16 + NATURAL_ORDER[k] % 8) as u8;
        place[1][k] = place[0][k] + 8;
        k += 1;
    }
    place
};

/// `ZIGZAG_BYTES[j][i]`: pshufb mask that takes the bytes of zigzag positions `16 * j..16 * j + 16` from natural rows
/// `2 * i` and `2 * i + 1`; the same in both lanes.
const ZIGZAG_BYTES: [[[u8; 32]; 4]; 4] = {
    let mut masks = [[[0x80; 32]; 4]; 4];
    let mut k = 0;
    while k < 64 {
        let n = NATURAL_ORDER[k];
        masks[k / 16][n / 16][k % 16] = (n % 16) as u8;
        masks[k / 16][n / 16][16 + k % 16] = (n % 16) as u8;
        k += 1;
    }
    masks
};

const ZIGZAG_USED: [[bool; 4]; 4] = {
    let mut used = [[false; 4]; 4];
    let mut k = 0;
    while k < 64 {
        used[k / 16][NATURAL_ORDER[k] / 16] = true;
        k += 1;
    }
    used
};

pub(super) struct Scan<'a> {
    pub(super) samples: &'a [u8],
    pub(super) geometry: &'a Geometry,
    pub(super) mcus: (usize, usize),
    pub(super) divs: &'a [Divisors; 2],
    pub(super) dc: &'a [HuffmanCodes; 2],
    pub(super) ac: &'a [HuffmanCodes; 2],
    /// MCUs between restart markers, 0 for none.
    pub(super) restart: usize,
}

/// Every plane of `comps` needs 8 bytes behind its samples, for the second half of a pair at the right edge.
#[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
pub(super) fn encode_scan(w: &mut BitWriter, scan: &Scan<'_>, comps: &mut [Component], chroma_rows: &mut [Vec<u8>; 2]) {
    let gray = comps.len() == 1;
    let (mcus_x, mcus_y) = scan.mcus;
    let mut pairs = [Pair {
        coefs: [0; 128],
        nonzero: [0; 2],
    }; MAX_PAIRS];
    let mut last_dc = [0_i32; 3];
    let (mut done, mut restart_index) = (0_usize, 0_u8);
    for my in 0..mcus_y {
        fill_strip::<true>(comps, scan.samples, scan.geometry, my, chroma_rows, gray);
        for first in (0..mcus_x).step_by(MCUS) {
            let count = MCUS.min(mcus_x - first);
            transform(comps, scan.divs, my, first, count, &mut pairs);
            w.reserve(count * MAX_BLOCKS_PER_MCU);
            for mx in 0..count {
                let mut row_pairs = 0;
                for (c, last) in comps.iter().zip(&mut last_dc) {
                    let (dc, ac) = (&scan.dc[c.table], &scan.ac[c.table]);
                    for yy in 0..c.v {
                        let row_exists = my * c.v + yy < c.height_in_blocks;
                        for xx in 0..c.h {
                            let bx = mx * c.h + xx;
                            if row_exists && first * c.h + bx < c.width_in_blocks {
                                let pair = &pairs[row_pairs + bx / 2];
                                encode_block(w, pair, bx % 2, last, dc, ac);
                            } else {
                                // A block that only fills the MCU repeats the DC of the one before it.
                                let (mut acc, mut free) = (w.acc, w.free);
                                for (code, len) in [dc.codes[0], ac.codes[END_OF_BLOCK]] {
                                    w.put(&mut acc, &mut free, code, len);
                                }
                                (w.acc, w.free) = (acc, free);
                            }
                        }
                        row_pairs += MCUS * c.h / 2;
                    }
                }
                done += 1;
                if scan.restart > 0 && done % scan.restart == 0 && done < mcus_x * mcus_y {
                    w.restart(restart_index);
                    restart_index = (restart_index + 1) & 7;
                    last_dc = [0; 3];
                }
            }
        }
    }
}

/// The blocks of `count` MCUs from MCU `first` of the strip `my`, component after component, row after row.
#[target_feature(enable = "avx2")]
fn transform(
    comps: &[Component],
    divs: &[Divisors; 2],
    my: usize,
    first: usize,
    count: usize,
    pairs: &mut [Pair; MAX_PAIRS],
) {
    let mut row_pairs = 0;
    for c in comps {
        for yy in 0..c.v {
            if my * c.v + yy < c.height_in_blocks {
                let blocks = first * c.h..((first + count) * c.h).min(c.width_in_blocks);
                for (bx, pair) in blocks.step_by(2).zip(&mut pairs[row_pairs..]) {
                    transform_pair(&c.plane, (yy * c.stride + bx) * 8, c.stride, &divs[c.table].simd, pair);
                }
            }
            row_pairs += MCUS * c.h / 2;
        }
    }
}

/// `jchuff.c` `encode_one_block` for block `half` of a pair. Not inlined: in the loop over the MCUs there are not enough
/// registers for the bit buffer.
#[inline(never)]
#[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
fn encode_block(w: &mut BitWriter, pair: &Pair, half: usize, last_dc: &mut i32, dc: &HuffmanCodes, ac: &HuffmanCodes) {
    let (mut acc, mut free) = (w.acc, w.free);
    let (coefs, place) = (&pair.coefs, &PLACE[half]);
    let dc_value = i32::from(coefs[half * 8]);
    let diff = dc_value - *last_dc;
    *last_dc = dc_value;
    let n = nbits(diff);
    let (code, len) = dc.codes[(n & 0xFF) as usize];
    w.put(&mut acc, &mut free, code | low_bits(diff + (diff >> 31), n), len);

    let mut rest = pair.nonzero[half] & !1;
    let mut next = 1_u32;
    while rest != 0 {
        let at = rest.trailing_zeros();
        rest &= rest - 1;
        let mut run = at - next;
        next = at + 1;
        while run > 15 {
            let (code, len) = ac.codes[ZEROS_16];
            w.put(&mut acc, &mut free, code, len);
            run -= 16;
        }
        let v = i32::from(coefs[usize::from(place[(at & 63) as usize]) % 128]);
        // A negative value is written as the value minus one, whose complement is the magnitude.
        let sign = v >> 31;
        let adjusted = v + sign;
        let n = 32 - (adjusted ^ sign).leading_zeros();
        let (code, len) = ac.codes[(((run << 4) | n) & 0xFF) as usize];
        w.put(&mut acc, &mut free, code | low_bits(adjusted, n), len);
    }
    if next != 64 {
        let (code, len) = ac.codes[END_OF_BLOCK];
        w.put(&mut acc, &mut free, code, len);
    }
    (w.acc, w.free) = (acc, free);
}

#[inline(always)]
fn low_bits(v: i32, n: u32) -> u32 {
    v as u32 & ((1_u32 << (n & 31)) - 1)
}

/// The blocks at `plane[at..]` and 8 samples to the right -> islow DCT -> reciprocal quantisation.
#[target_feature(enable = "avx2")]
fn transform_pair(plane: &[u8], at: usize, stride: usize, div: &[[u16; 64]; 3], out: &mut Pair) {
    let area = &plane[at..at + 7 * stride + 16];
    let mut bytes = [_mm_setzero_si128(); 8];
    for (r, row) in bytes.iter_mut().enumerate() {
        // SAFETY: `r < 8`, so the 16 bytes at `r * stride` lie inside `area`; loadu needs no alignment.
        *row = unsafe { _mm_loadu_si128(area.as_ptr().add(r * stride).cast()) };
    }
    let first_samples = _mm_set_epi64x(0x0808_0808_0808_0808, 0);
    let splat = _mm_shuffle_epi8(bytes[0], first_samples);
    let mut same = _mm_cmpeq_epi8(bytes[0], splat);
    for &row in &bytes[1..] {
        same = _mm_and_si128(same, _mm_cmpeq_epi8(row, splat));
    }
    let recip = |v: __m256i, row: usize| {
        let load = |table: &[u16; 64]| {
            // SAFETY: a row is 8 in-bounds u16 (16 bytes); loadu has no alignment requirement.
            _mm256_broadcastsi128_si256(unsafe { _mm_loadu_si128(table[row * 8..row * 8 + 8].as_ptr().cast()) })
        };
        let [recip, corr, scale] = div;
        let magnitude = _mm256_add_epi16(_mm256_abs_epi16(v), load(corr));
        let q = _mm256_mulhi_epu16(_mm256_mulhi_epu16(magnitude, load(recip)), load(scale));
        _mm256_sign_epi16(q, v)
    };
    if _mm_movemask_epi8(same) == 0xFFFF {
        // Blank paper and flat screens: the DCT of a constant block is exact, 64 * (sample - 128) and nothing else.
        let level = _mm256_sub_epi16(_mm256_cvtepu8_epi16(bytes[0]), _mm256_set1_epi16(128));
        let dc = recip(_mm256_slli_epi16::<6>(level), 0);
        out.coefs[0] = _mm256_extract_epi16::<0>(dc) as i16;
        out.coefs[8] = _mm256_extract_epi16::<8>(dc) as i16;
        out.nonzero = [0; 2];
        return;
    }
    let mut rows = [_mm256_setzero_si256(); 8];
    for (row, b) in rows.iter_mut().zip(bytes) {
        *row = _mm256_sub_epi16(_mm256_cvtepu8_epi16(b), _mm256_set1_epi16(128));
    }
    let mut coefs = fdct_pass::<true>(transpose(fdct_pass::<false>(transpose(rows))));
    for (r, v) in coefs.iter_mut().enumerate() {
        *v = recip(*v, r);
        // SAFETY: `coefs[r * 16..r * 16 + 16]` is 16 in-bounds i16 (32 bytes); storeu has no alignment requirement.
        unsafe { _mm256_storeu_si256(out.coefs[r * 16..r * 16 + 16].as_mut_ptr().cast(), *v) };
    }
    out.nonzero = zigzag_masks(&coefs);
}

/// Bit k of mask b is set when block b has a non-zero coefficient at zigzag position k.
#[target_feature(enable = "avx2")]
fn zigzag_masks(coefs: &[__m256i; 8]) -> [u64; 2] {
    let mut bytes = [_mm256_setzero_si256(); 4];
    for (i, v) in bytes.iter_mut().enumerate() {
        // The saturation keeps zero as zero and anything else non-zero.
        *v = _mm256_packs_epi16(coefs[2 * i], coefs[2 * i + 1]);
    }
    let mut nonzero = [0_u64; 2];
    for (j, masks) in ZIGZAG_BYTES.iter().enumerate() {
        let mut v = _mm256_setzero_si256();
        for (i, mask) in masks.iter().enumerate() {
            if ZIGZAG_USED[j][i] {
                // SAFETY: a 32-byte constant array; loadu has no alignment requirement.
                let mask = unsafe { _mm256_loadu_si256(mask.as_ptr().cast()) };
                v = _mm256_or_si256(v, _mm256_shuffle_epi8(bytes[i], mask));
            }
        }
        let set = !(_mm256_movemask_epi8(_mm256_cmpeq_epi8(v, _mm256_setzero_si256())) as u32);
        nonzero[0] |= u64::from(set & 0xFFFF) << (16 * j);
        nonzero[1] |= u64::from(set >> 16) << (16 * j);
    }
    nonzero
}

/// 8x8 transpose of i16 in each lane.
#[target_feature(enable = "avx2")]
fn transpose(r: [__m256i; 8]) -> [__m256i; 8] {
    let (a0, a1) = (_mm256_unpacklo_epi16(r[0], r[1]), _mm256_unpackhi_epi16(r[0], r[1]));
    let (a2, a3) = (_mm256_unpacklo_epi16(r[2], r[3]), _mm256_unpackhi_epi16(r[2], r[3]));
    let (a4, a5) = (_mm256_unpacklo_epi16(r[4], r[5]), _mm256_unpackhi_epi16(r[4], r[5]));
    let (a6, a7) = (_mm256_unpacklo_epi16(r[6], r[7]), _mm256_unpackhi_epi16(r[6], r[7]));
    let (b0, b1) = (_mm256_unpacklo_epi32(a0, a2), _mm256_unpackhi_epi32(a0, a2));
    let (b2, b3) = (_mm256_unpacklo_epi32(a1, a3), _mm256_unpackhi_epi32(a1, a3));
    let (b4, b5) = (_mm256_unpacklo_epi32(a4, a6), _mm256_unpackhi_epi32(a4, a6));
    let (b6, b7) = (_mm256_unpacklo_epi32(a5, a7), _mm256_unpackhi_epi32(a5, a7));
    [
        _mm256_unpacklo_epi64(b0, b4),
        _mm256_unpackhi_epi64(b0, b4),
        _mm256_unpacklo_epi64(b1, b5),
        _mm256_unpackhi_epi64(b1, b5),
        _mm256_unpacklo_epi64(b2, b6),
        _mm256_unpackhi_epi64(b2, b6),
        _mm256_unpacklo_epi64(b3, b7),
        _mm256_unpackhi_epi64(b3, b7),
    ]
}

/// One pass of `jfdctint.c` on 16 columns, the multiplications regrouped into `pmaddwd` pairs (the same integers as
/// `fdct_pass`).
#[target_feature(enable = "avx2")]
fn fdct_pass<const SECOND: bool>(d: [__m256i; 8]) -> [__m256i; 8] {
    const F_0_298: i16 = 2446;
    const F_0_390: i16 = 3196;
    const F_0_541: i16 = 4433;
    const F_0_765: i16 = 6270;
    const F_0_899: i16 = 7373;
    const F_1_175: i16 = 9633;
    const F_1_501: i16 = 12299;
    const F_1_847: i16 = 15137;
    const F_1_961: i16 = 16069;
    const F_2_053: i16 = 16819;
    const F_2_562: i16 = 20995;
    const F_3_072: i16 = 25172;
    let round = _mm256_set1_epi32(if SECOND { 1 << 14 } else { 1 << 10 });
    let descale = |v: __m256i| {
        let v = _mm256_add_epi32(v, round);
        if SECOND {
            _mm256_srai_epi32::<15>(v)
        } else {
            _mm256_srai_epi32::<11>(v)
        }
    };
    let products = |(lo, hi): (__m256i, __m256i), a: i16, b: i16| {
        let k = _mm256_set1_epi32(((u32::from(b as u16) << 16) | u32::from(a as u16)) as i32);
        (_mm256_madd_epi16(lo, k), _mm256_madd_epi16(hi, k))
    };
    let interleave = |a: __m256i, b: __m256i| (_mm256_unpacklo_epi16(a, b), _mm256_unpackhi_epi16(a, b));
    let sum = |a: (__m256i, __m256i), b: (__m256i, __m256i)| {
        _mm256_packs_epi32(descale(_mm256_add_epi32(a.0, b.0)), descale(_mm256_add_epi32(a.1, b.1)))
    };

    let (t0, t7) = (_mm256_add_epi16(d[0], d[7]), _mm256_sub_epi16(d[0], d[7]));
    let (t1, t6) = (_mm256_add_epi16(d[1], d[6]), _mm256_sub_epi16(d[1], d[6]));
    let (t2, t5) = (_mm256_add_epi16(d[2], d[5]), _mm256_sub_epi16(d[2], d[5]));
    let (t3, t4) = (_mm256_add_epi16(d[3], d[4]), _mm256_sub_epi16(d[3], d[4]));

    let (t10, t13) = (_mm256_add_epi16(t0, t3), _mm256_sub_epi16(t0, t3));
    let (t11, t12) = (_mm256_add_epi16(t1, t2), _mm256_sub_epi16(t1, t2));
    let scale = |v: __m256i| {
        if SECOND {
            _mm256_srai_epi16::<2>(_mm256_add_epi16(v, _mm256_set1_epi16(2)))
        } else {
            _mm256_slli_epi16::<2>(v)
        }
    };
    let even = interleave(t13, t12);
    let (o2_lo, o2_hi) = products(even, F_0_541 + F_0_765, F_0_541);
    let (o6_lo, o6_hi) = products(even, F_0_541, F_0_541 - F_1_847);

    let z = interleave(_mm256_add_epi16(t4, t6), _mm256_add_epi16(t5, t7));
    let z3 = products(z, F_1_175 - F_1_961, F_1_175);
    let z4 = products(z, F_1_175, F_1_175 - F_0_390);
    let (t47, t56) = (interleave(t4, t7), interleave(t5, t6));
    [
        scale(_mm256_add_epi16(t10, t11)),
        sum(products(t47, -F_0_899, F_1_501 - F_0_899), z4),
        _mm256_packs_epi32(descale(o2_lo), descale(o2_hi)),
        sum(products(t56, -F_2_562, F_3_072 - F_2_562), z3),
        scale(_mm256_sub_epi16(t10, t11)),
        sum(products(t56, F_2_053 - F_2_562, -F_2_562), z4),
        _mm256_packs_epi32(descale(o6_lo), descale(o6_hi)),
        sum(products(t47, F_0_298 - F_0_899, -F_0_899), z3),
    ]
}
