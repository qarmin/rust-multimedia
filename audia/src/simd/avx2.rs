//! Vectors of eight numbers for processors with AVX2.
#![expect(unsafe_code, reason = "instructions of one kind of processor have no safe interface")]
#![expect(clippy::indexing_slicing, reason = "the caller gives enough numbers")]

use core::{
    arch::x86_64::{
        __m256, _mm256_add_ps, _mm256_castpd_ps, _mm256_castps_pd, _mm256_loadu_ps, _mm256_mul_ps,
        _mm256_permute2f128_ps, _mm256_permute4x64_pd, _mm256_permutevar8x32_ps, _mm256_set1_ps, _mm256_setr_epi32,
        _mm256_shuffle_ps, _mm256_storeu_ps, _mm256_sub_ps, _mm256_unpackhi_ps, _mm256_unpacklo_ps, _mm256_xor_ps,
    },
    ops::{Add, Mul, Neg, Sub},
};

use super::Vectors;

const LANES: usize = 8;

/// Exists only on processors with AVX2, BMI1, BMI2 and LZCNT.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Avx2(());

impl Avx2 {
    /// The answer is kept by the standard library. Without it nothing can be asked, and only what the whole build is made for counts.
    #[inline(always)]
    pub(crate) fn detect() -> Option<Self> {
        #[cfg(feature = "std")]
        let is_there = is_x86_feature_detected!("avx2")
            && is_x86_feature_detected!("bmi1")
            && is_x86_feature_detected!("bmi2")
            && is_x86_feature_detected!("lzcnt");
        #[cfg(not(feature = "std"))]
        let is_there = cfg!(all(
            target_feature = "avx2",
            target_feature = "bmi1",
            target_feature = "bmi2",
            target_feature = "lzcnt"
        ));
        is_there.then_some(Self(()))
    }
}

/// Only made with the help of an [`Avx2`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Vector(__m256);

macro_rules! operator {
    ($trait:ident, $name:ident, $instruction:ident) => {
        impl $trait for Vector {
            type Output = Self;

            #[inline(always)]
            fn $name(self, other: Self) -> Self {
                // SAFETY: vectors only exist on processors with AVX2.
                Self(unsafe { $instruction(self.0, other.0) })
            }
        }
    };
}

operator!(Add, add, _mm256_add_ps);
operator!(Sub, sub, _mm256_sub_ps);
operator!(Mul, mul, _mm256_mul_ps);

impl Neg for Vector {
    type Output = Self;

    #[inline(always)]
    fn neg(self) -> Self {
        // SAFETY: vectors only exist on processors with AVX2.
        Self(unsafe { _mm256_xor_ps(self.0, _mm256_set1_ps(-0.0)) })
    }
}

impl Vectors for Avx2 {
    type Vector = Vector;
    const COUNT: usize = LANES;

    #[inline(always)]
    fn splat(self, value: f32) -> Vector {
        // SAFETY: `self` only exists on processors with AVX2.
        Vector(unsafe { _mm256_set1_ps(value) })
    }

    #[inline(always)]
    fn load_at(self, from: &[f32], at: usize) -> Vector {
        check(from, at);
        // SAFETY: `self` only exists on processors with AVX2, and the slice has eight numbers from there on.
        Vector(unsafe { _mm256_loadu_ps(from.as_ptr().add(at)) })
    }

    #[inline(always)]
    fn store_at(self, vector: Vector, to: &mut [f32], at: usize) {
        check(to, at);
        // SAFETY: `self` only exists on processors with AVX2, and the slice has eight numbers from there on.
        unsafe { _mm256_storeu_ps(to.as_mut_ptr().add(at), vector.0) }
    }

    #[inline(always)]
    fn reversed(self, vector: Vector) -> Vector {
        // SAFETY: `self` only exists on processors with AVX2.
        Vector(unsafe { _mm256_permutevar8x32_ps(vector.0, _mm256_setr_epi32(7, 6, 5, 4, 3, 2, 1, 0)) })
    }

    #[inline(always)]
    fn load_pairs(self, from: &[[f32; 2]]) -> [Vector; 2] {
        /// Undoes that shuffles work on both halves of a register apart.
        const IN_ORDER: i32 = 0b11_01_10_00;
        let from = from[..LANES].as_flattened();
        let (low, high) = (self.load(from), self.load(&from[LANES..]));
        // SAFETY: `self` only exists on processors with AVX2.
        unsafe {
            let first = _mm256_shuffle_ps::<0b10_00_10_00>(low.0, high.0);
            let second = _mm256_shuffle_ps::<0b11_01_11_01>(low.0, high.0);
            [first, second].map(|part| {
                Vector(_mm256_castpd_ps(_mm256_permute4x64_pd::<IN_ORDER>(_mm256_castps_pd(
                    part,
                ))))
            })
        }
    }

    #[inline(always)]
    fn store_pairs(self, [first, second]: [Vector; 2], to: &mut [[f32; 2]]) {
        let to = to[..LANES].as_flattened_mut();
        // SAFETY: `self` only exists on processors with AVX2.
        let halves = unsafe {
            let low = _mm256_unpacklo_ps(first.0, second.0);
            let high = _mm256_unpackhi_ps(first.0, second.0);
            [
                _mm256_permute2f128_ps::<0x20>(low, high),
                _mm256_permute2f128_ps::<0x31>(low, high),
            ]
        };
        self.store(Vector(halves[0]), to);
        self.store(Vector(halves[1]), &mut to[LANES..]);
    }

    #[inline(always)]
    fn store_columns(self, columns: [Vector; 8], to: &mut [[f32; 8]]) {
        let columns = columns.map(|column| column.0);
        // SAFETY: `self` only exists on processors with AVX2.
        let rows = unsafe {
            // Four rows of the first four columns, each with the row four further down behind it.
            let first = fours([columns[0], columns[1], columns[2], columns[3]]);
            let last = fours([columns[4], columns[5], columns[6], columns[7]]);
            [
                _mm256_permute2f128_ps::<0x20>(first[0], last[0]),
                _mm256_permute2f128_ps::<0x20>(first[1], last[1]),
                _mm256_permute2f128_ps::<0x20>(first[2], last[2]),
                _mm256_permute2f128_ps::<0x20>(first[3], last[3]),
                _mm256_permute2f128_ps::<0x31>(first[0], last[0]),
                _mm256_permute2f128_ps::<0x31>(first[1], last[1]),
                _mm256_permute2f128_ps::<0x31>(first[2], last[2]),
                _mm256_permute2f128_ps::<0x31>(first[3], last[3]),
            ]
        };
        for (row, to) in rows.into_iter().zip(&mut to[..LANES]) {
            self.store(Vector(row), to);
        }
    }
}

/// Panics when there are no eight numbers at a place. A single comparison, which the compiler shares among slices of the same length; those of two subslices cost a quarter of a transform.
#[inline(always)]
fn check(numbers: &[f32], at: usize) {
    assert!(numbers.len() >= LANES && at <= numbers.len() - LANES);
}

/// Four rows of four columns, in both halves of the registers.
#[inline]
#[target_feature(enable = "avx2")]
fn fours([a, b, c, d]: [__m256; 4]) -> [__m256; 4] {
    let (low_ab, high_ab) = (_mm256_unpacklo_ps(a, b), _mm256_unpackhi_ps(a, b));
    let (low_cd, high_cd) = (_mm256_unpacklo_ps(c, d), _mm256_unpackhi_ps(c, d));
    [
        _mm256_shuffle_ps::<0b01_00_01_00>(low_ab, low_cd),
        _mm256_shuffle_ps::<0b11_10_11_10>(low_ab, low_cd),
        _mm256_shuffle_ps::<0b01_00_01_00>(high_ab, high_cd),
        _mm256_shuffle_ps::<0b11_10_11_10>(high_ab, high_cd),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simd::Single;

    /// Every function against the one for single numbers.
    #[test]
    fn vectors_do_the_same_as_single_numbers() {
        let Some(vectors) = Avx2::detect() else {
            return;
        };
        let numbers: Vec<f32> = (0..64_u8).map(|index| f32::from(index) * 1.7 - 40.0).collect();
        let pairs = numbers.as_chunks().0;
        let columns: &[[f32; LANES]; 8] = numbers.as_chunks().0.first_chunk().unwrap();
        let stored = |vector| {
            let mut out = [0.0; LANES];
            vectors.store(vector, &mut out);
            out
        };
        let (a, b) = (vectors.load(&columns[1]), vectors.load(&columns[2]));
        let results = [a + b, a - b, a * b, -a, vectors.splat(3.0), vectors.reversed(a)].map(stored);
        let [first, second] = vectors.load_pairs(pairs).map(stored);
        let mut rows = [[0.0; 8]; LANES];
        vectors.store_columns(columns.map(|column| vectors.load(&column)), &mut rows);
        for lane in 0..LANES {
            let (a, b) = (columns[1][lane], columns[2][lane]);
            let expected = [a + b, a - b, a * b, -a, 3.0, columns[1][LANES - 1 - lane]];
            assert_eq!(results.map(|result| result[lane]), expected);
            assert_eq!([first[lane], second[lane]], Single.load_pairs(&pairs[lane..]));
            assert_eq!(rows[lane], columns.map(|column| column[lane]));
        }
        let mut again = [[0.0; 2]; LANES];
        vectors.store_pairs(vectors.load_pairs(pairs), &mut again);
        assert_eq!(again, pairs[..LANES]);
    }
}
