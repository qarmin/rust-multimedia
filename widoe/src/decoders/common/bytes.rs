//! Sixteen samples of 8 bits at once, with SSE2 where it is always there and with arrays elsewhere. Both give the same.

#![expect(clippy::indexing_slicing, reason = "all indices run over arrays of known sizes")]

#[cfg(not(target_arch = "x86_64"))]
pub use arrays::{Bytes, add_row, put_row};
#[cfg(target_arch = "x86_64")]
pub use sse2::{Bytes, add_row, put_row};

#[cfg(target_arch = "x86_64")]
mod sse2 {
    use std::arch::x86_64::{
        __m128i, _mm_add_epi16, _mm_adds_epi16, _mm_and_si128, _mm_avg_epu8, _mm_loadl_epi64, _mm_loadu_si128,
        _mm_packs_epi32, _mm_packus_epi16, _mm_set1_epi8, _mm_set1_epi16, _mm_setzero_si128, _mm_srli_epi16,
        _mm_storel_epi64, _mm_storeu_si128, _mm_sub_epi8, _mm_unpackhi_epi8, _mm_unpacklo_epi8, _mm_xor_si128,
    };

    /// Eight or sixteen samples; the upper half does not matter for eight.
    #[derive(Clone, Copy)]
    pub struct Bytes(__m128i);

    impl Bytes {
        #[inline]
        pub fn load<const WIDTH: usize>(samples: &[u8; WIDTH]) -> Self {
            const { assert!(WIDTH == 8 || WIDTH == 16, "no other vectors") };
            let from = samples.as_ptr().cast();
            // SAFETY: as many bytes are read as the array has.
            Self(unsafe {
                if WIDTH == 16 {
                    _mm_loadu_si128(from)
                } else {
                    _mm_loadl_epi64(from)
                }
            })
        }

        #[inline]
        pub fn store<const WIDTH: usize>(self, samples: &mut [u8; WIDTH]) {
            const { assert!(WIDTH == 8 || WIDTH == 16, "no other vectors") };
            let to = samples.as_mut_ptr().cast();
            // SAFETY: as many bytes are written as the array has.
            unsafe {
                if WIDTH == 16 {
                    _mm_storeu_si128(to, self.0);
                } else {
                    _mm_storel_epi64(to, self.0);
                }
            }
        }

        /// Halves are rounded up.
        #[inline]
        pub fn mean(self, other: Self) -> Self {
            // SAFETY: this module is only there with SSE2.
            Self(unsafe { _mm_avg_epu8(self.0, other.0) })
        }

        /// Halves are rounded down.
        #[inline]
        pub fn mean_down(self, other: Self) -> Self {
            // SAFETY: this module is only there with SSE2.
            unsafe {
                let odd = _mm_and_si128(_mm_xor_si128(self.0, other.0), _mm_set1_epi8(1));
                Self(_mm_sub_epi8(_mm_avg_epu8(self.0, other.0), odd))
            }
        }

        /// The mean of four, to whose sum `rounding` is added.
        #[inline]
        pub fn mean_of_four(samples: [Self; 4], rounding: u16) -> Self {
            let [a, b, c, d] = samples.map(|samples| samples.0);
            // SAFETY: this module is only there with SSE2.
            unsafe {
                let (zero, rounding) = (_mm_setzero_si128(), _mm_set1_epi16(rounding.cast_signed()));
                let mean = |[a, b, c, d]: [__m128i; 4]| {
                    let sum = _mm_add_epi16(_mm_add_epi16(a, b), _mm_add_epi16(c, d));
                    _mm_srli_epi16::<2>(_mm_add_epi16(sum, rounding))
                };
                let low = mean([a, b, c, d].map(|samples| _mm_unpacklo_epi8(samples, zero)));
                let high = mean([a, b, c, d].map(|samples| _mm_unpackhi_epi8(samples, zero)));
                Self(_mm_packus_epi16(low, high))
            }
        }
    }

    #[inline]
    fn narrow(values: &[i32; 8]) -> __m128i {
        let (halves, _) = values.as_chunks::<4>();
        // SAFETY: each half has 16 bytes, and this module is only there with SSE2.
        unsafe {
            let [low, high] = [0, 1].map(|half: usize| _mm_loadu_si128(halves[half].as_ptr().cast()));
            _mm_packs_epi32(low, high)
        }
    }

    /// Writes values, cut to the range of samples.
    #[inline]
    pub fn put_row(samples: &mut [u8; 8], values: &[i32; 8]) {
        let values = narrow(values);
        // SAFETY: this module is only there with SSE2.
        Bytes(unsafe { _mm_packus_epi16(values, values) }).store(samples);
    }

    /// Adds values to samples and cuts the sums to their range.
    #[inline]
    pub fn add_row(samples: &mut [u8; 8], values: &[i32; 8]) {
        // SAFETY: this module is only there with SSE2.
        let sums = unsafe {
            let before = _mm_unpacklo_epi8(Bytes::load(samples).0, _mm_setzero_si128());
            let sums = _mm_adds_epi16(before, narrow(values));
            _mm_packus_epi16(sums, sums)
        };
        Bytes(sums).store(samples);
    }
}

#[cfg(any(test, not(target_arch = "x86_64")))]
mod arrays {
    use std::array;

    /// Eight or sixteen samples; the upper half does not matter for eight.
    #[derive(Clone, Copy)]
    pub struct Bytes([u8; 16]);

    impl Bytes {
        #[inline]
        pub fn load<const WIDTH: usize>(samples: &[u8; WIDTH]) -> Self {
            Self(array::from_fn(|x| if x < WIDTH { samples[x] } else { 0 }))
        }

        #[inline]
        pub fn store<const WIDTH: usize>(self, samples: &mut [u8; WIDTH]) {
            *samples = array::from_fn(|x| self.0[x]);
        }

        /// Halves are rounded up.
        #[inline]
        pub fn mean(self, other: Self) -> Self {
            Self(array::from_fn(|x| {
                self.0[x].midpoint(other.0[x]) + ((self.0[x] ^ other.0[x]) & 1)
            }))
        }

        /// Halves are rounded down.
        #[inline]
        pub fn mean_down(self, other: Self) -> Self {
            Self(array::from_fn(|x| self.0[x].midpoint(other.0[x])))
        }

        /// The mean of four, to whose sum `rounding` is added.
        #[inline]
        pub fn mean_of_four(samples: [Self; 4], rounding: u16) -> Self {
            Self(array::from_fn(|x| {
                let sum: u16 = samples.iter().map(|samples| u16::from(samples.0[x])).sum();
                ((sum + rounding) >> 2) as u8
            }))
        }
    }

    /// Writes values, cut to the range of samples.
    #[inline]
    pub fn put_row(samples: &mut [u8; 8], values: &[i32; 8]) {
        *samples = values.map(|value| value.clamp(0, 255) as u8);
    }

    /// Adds values to samples and cuts the sums to their range.
    #[inline]
    pub fn add_row(samples: &mut [u8; 8], values: &[i32; 8]) {
        *samples = array::from_fn(|x| i32::from(samples[x]).saturating_add(values[x]).clamp(0, 255) as u8);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrays_give_the_same() {
        let rows: [[u8; 16]; 4] = std::array::from_fn(|row| std::array::from_fn(|x| (x * 67 + row * 29 + x * x) as u8));
        let edges: [u8; 16] = std::array::from_fn(|x| if x % 3 == 0 { 255 } else { x as u8 });
        for other in [rows[1], edges] {
            let samples = [rows[0], other, rows[2], rows[3]];
            let (vectors, plain) = (
                samples.map(|row| Bytes::load(&row)),
                samples.map(|row| arrays::Bytes::load(&row)),
            );
            let result = |vector: Bytes| {
                let (mut wide, mut half) = ([0; 16], [0; 8]);
                vector.store(&mut wide);
                vector.store(&mut half);
                assert_eq!(wide[..8], half);
                wide
            };
            let expected = |plain: arrays::Bytes| {
                let mut wide = [0; 16];
                plain.store(&mut wide);
                wide
            };
            assert_eq!(result(vectors[0].mean(vectors[1])), expected(plain[0].mean(plain[1])));
            assert_eq!(
                result(vectors[0].mean_down(vectors[1])),
                expected(plain[0].mean_down(plain[1]))
            );
            for rounding in [1, 2] {
                let expected = expected(arrays::Bytes::mean_of_four(plain, rounding));
                assert_eq!(result(Bytes::mean_of_four(vectors, rounding)), expected);
            }
        }
        let values = [0, -300, 300, 40, -40, 70_000, -70_000, 255];
        for start in [0, 100, 255] {
            let mut samples = [[start; 8]; 4];
            put_row(&mut samples[0], &values);
            arrays::put_row(&mut samples[1], &values);
            add_row(&mut samples[2], &values);
            arrays::add_row(&mut samples[3], &values);
            assert_eq!((samples[0], samples[2]), (samples[1], samples[3]));
        }
    }
}
