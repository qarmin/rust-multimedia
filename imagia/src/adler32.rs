//! Adler-32 of zlib streams (RFC 1950). The AVX2 build of the loop is chosen at run time also without `std`.

const MODULUS: u32 = 65521;
const LANE: usize = 32;
/// Lanes whose sums per column fit in 16 bits: 255 * n * (n + 1) / 2 < 2^16.
const LANES_IN_U16: usize = 22;
/// Bytes after which the sums have to be reduced: at most 5552, the largest n with
/// 255 * n * (n + 1) / 2 + (n + 1) * (MODULUS - 1) < 2^32.
const REDUCE_EVERY: usize = 7 * LANES_IN_U16 * LANE;

#[derive(Clone)]
pub(crate) struct Adler32 {
    a: u32,
    b: u32,
}

impl Adler32 {
    pub(crate) const fn new() -> Self {
        Self { a: 1, b: 0 }
    }

    pub(crate) fn write(&mut self, data: &[u8]) {
        #[cfg(target_arch = "x86_64")]
        if data.len() >= LANE && crate::cpu::cpu_has!("avx2") {
            // SAFETY: AVX2 was just detected.
            unsafe { self.write_avx2(data) };
            return;
        }
        self.write_portable(data);
    }

    pub(crate) const fn finish(&self) -> u32 {
        (self.b << 16) | self.a
    }

    #[inline(always)]
    fn write_portable(&mut self, data: &[u8]) {
        for chunk in data.chunks(REDUCE_EVERY) {
            let (lanes, tail) = chunk.as_chunks::<LANE>();
            let (mut a, mut b) = sums(lanes, self.a, self.b);
            for &x in tail {
                a += u32::from(x);
                b += a;
            }
            self.a = a % MODULUS;
            self.b = b % MODULUS;
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn write_avx2(&mut self, data: &[u8]) {
        for chunk in data.chunks(REDUCE_EVERY) {
            let (pairs, tail) = chunk.as_chunks::<{ 2 * LANE }>();
            if !pairs.is_empty() {
                (self.a, self.b) = avx2::sums(pairs, self.a, self.b);
            }
            self.write_portable(tail);
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
mod avx2 {
    use core::arch::x86_64::{
        __m256i, _mm_add_epi32, _mm_cvtsi128_si32, _mm_shuffle_epi32, _mm256_add_epi32, _mm256_castsi256_si128,
        _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_madd_epi16, _mm256_maddubs_epi16, _mm256_sad_epu8,
        _mm256_set1_epi16, _mm256_setzero_si256, _mm256_slli_epi32,
    };

    use super::{LANE, MODULUS};

    /// How often each byte of a pair of lanes is counted in `b`.
    const WEIGHTS: [u8; 2 * LANE] = {
        let mut weights = [0; 2 * LANE];
        let mut i = 0;
        while i < 2 * LANE {
            weights[i] = (2 * LANE - i) as u8;
            i += 1;
        }
        weights
    };

    #[target_feature(enable = "avx2")]
    fn load(lane: &[u8; LANE]) -> __m256i {
        // SAFETY: the array has the size of the register.
        unsafe { _mm256_loadu_si256(lane.as_ptr().cast()) }
    }

    #[target_feature(enable = "avx2")]
    fn total(sums: __m256i) -> u32 {
        let half = _mm_add_epi32(_mm256_castsi256_si128(sums), _mm256_extracti128_si256::<1>(sums));
        let quarter = _mm_add_epi32(half, _mm_shuffle_epi32::<0b10_11_00_01>(half));
        let all = _mm_add_epi32(quarter, _mm_shuffle_epi32::<0b01_00_11_10>(quarter));
        _mm_cvtsi128_si32(all).cast_unsigned()
    }

    /// The reduced sums after at most `REDUCE_EVERY` bytes.
    #[target_feature(enable = "avx2")]
    pub(super) fn sums(pairs: &[[u8; 2 * LANE]], a: u32, b: u32) -> (u32, u32) {
        let zero = _mm256_setzero_si256();
        let ones = _mm256_set1_epi16(1);
        let (weights, _) = WEIGHTS.as_chunks::<LANE>();
        let (high, low) = (load(&weights[0]), load(&weights[1]));
        // `earlier` adds up the plain sums before every pair, which count 64 times in `b`
        let (mut plain, mut earlier, mut weighted) = (zero, zero, zero);
        for pair in pairs {
            let (lanes, _) = pair.as_chunks::<LANE>();
            let (first, second) = (load(&lanes[0]), load(&lanes[1]));
            earlier = _mm256_add_epi32(earlier, plain);
            let bytes = _mm256_add_epi32(_mm256_sad_epu8(first, zero), _mm256_sad_epu8(second, zero));
            plain = _mm256_add_epi32(plain, bytes);
            let first = _mm256_madd_epi16(_mm256_maddubs_epi16(first, high), ones);
            let second = _mm256_madd_epi16(_mm256_maddubs_epi16(second, low), ones);
            weighted = _mm256_add_epi32(weighted, _mm256_add_epi32(first, second));
        }
        let weighted = _mm256_add_epi32(weighted, _mm256_slli_epi32::<6>(earlier));
        let bytes = (pairs.len() * 2 * LANE) as u32;
        (
            (a + total(plain)) % MODULUS,
            (b + a * bytes + total(weighted)) % MODULUS,
        )
    }
}

/// How often each byte of a lane is counted in `b`: the first one 32 times, the last one once.
const WEIGHTS: [u8; LANE] = {
    let mut weights = [0; LANE];
    let mut i = 0;
    while i < LANE {
        weights[i] = (LANE - i) as u8;
        i += 1;
    }
    weights
};

/// The unreduced sums after `lanes`, inlined to be compiled for AVX2 too. 16-bit sums per column are what compilers turn into vector code on every target.
#[inline(always)]
fn sums(lanes: &[[u8; LANE]], mut a: u32, mut b: u32) -> (u32, u32) {
    for block in lanes.chunks(LANES_IN_U16) {
        // `earlier` adds up the plain sums before every lane, which count 32 times in `b`
        let (mut plain, mut earlier) = ([0u16; LANE], [0u16; LANE]);
        for lane in block {
            for ((plain, earlier), &x) in plain.iter_mut().zip(&mut earlier).zip(lane) {
                *earlier += *plain;
                *plain += u16::from(x);
            }
        }
        b += a * (block.len() * LANE) as u32;
        for ((&plain, &earlier), &weight) in plain.iter().zip(&earlier).zip(&WEIGHTS) {
            a += u32::from(plain);
            b += u32::from(earlier) * LANE as u32 + u32::from(plain) * u32::from(weight);
        }
    }
    (a, b)
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::*;

    /// The definition in RFC 1950.
    fn reference(data: &[u8]) -> u32 {
        let (mut a, mut b) = (1u32, 0u32);
        for &x in data {
            a = (a + u32::from(x)) % MODULUS;
            b = (b + a) % MODULUS;
        }
        (b << 16) | a
    }

    fn both(data: &[u8]) -> [u32; 2] {
        let mut chosen = Adler32::new();
        chosen.write(data);
        let mut portable = Adler32::new();
        portable.write_portable(data);
        [chosen.finish(), portable.finish()]
    }

    #[test]
    fn known_text() {
        assert_eq!(both(b"Wikipedia"), [0x11E6_0398; 2]);
        assert_eq!(both(b""), [1; 2]);
    }

    #[test]
    fn sums_do_not_overflow_on_the_largest_bytes() {
        // the second write starts from sums that are nearly as large as they can be
        let data = [0xFF; 3 * REDUCE_EVERY + 31];
        assert_eq!(both(&data), [reference(&data); 2]);
        let mut largest = Adler32 {
            a: MODULUS - 1,
            b: MODULUS - 1,
        };
        let mut expected = (u64::from(largest.a), u64::from(largest.b));
        for _ in 0..REDUCE_EVERY {
            expected.0 += 255;
            expected.1 += expected.0;
        }
        largest.write(&data[..REDUCE_EVERY]);
        let modulus = u64::from(MODULUS);
        assert_eq!(
            (u64::from(largest.a), u64::from(largest.b)),
            (expected.0 % modulus, expected.1 % modulus)
        );
    }

    #[test]
    fn every_length_and_split() {
        let data: Vec<u8> = (0..6000u32)
            .map(|i| (i.wrapping_mul(0x9E37_79B1) >> 24) as u8)
            .collect();
        for len in (0..200).chain(REDUCE_EVERY - 50..REDUCE_EVERY + 50) {
            assert_eq!(both(&data[..len]), [reference(&data[..len]); 2], "{len} bytes");
        }
        for split in 0..100 {
            let mut parts = Adler32::new();
            parts.write(&data[..split]);
            parts.write(&data[split..]);
            assert_eq!(parts.finish(), reference(&data), "split at {split}");
        }
    }
}
