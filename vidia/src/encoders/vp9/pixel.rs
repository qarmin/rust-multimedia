//! What differs between samples of 8 and of 10 bits.

#![allow(
    clippy::inline_always,
    clippy::allow_attributes,
    reason = "only code that is inlined into a function with target features is compiled for them"
)]

use std::borrow::Cow;

use wide::{i16x8, u8x16};

use crate::encoders::{
    common::{
        kernels::{self, Block},
        steady::Sample,
    },
    vp9::{
        inter::{FILTER_BITS, TAPS},
        quantizer_tables::{AC_QUANTIZERS, DC_QUANTIZERS},
    },
};

const BYTE_BITS: u32 = 8;
const DEEP_BITS: u32 = 10;
/// Samples that the loop filter works on at once.
pub const LANES: usize = 8;
/// Added to the sums of the filter for bytes, so that they are positive and still fit 16 bits; a multiple of the unit of the filter.
const BIAS: u16 = 108 << FILTER_BITS;

/// A sample of one of the depths that are encoded. The functions over blocks are described in [`kernels`].
pub trait Pixel: Sample + 'static {
    const DEPTH: u32;
    /// Beyond those of a byte.
    const MORE_BITS: u32 = Self::DEPTH - BYTE_BITS;
    const HIGHEST: i32 = (1 << Self::DEPTH) - 1;
    const MIDDLE: i32 = 1 << (Self::DEPTH - 1);
    /// The steps of the quantiser by its index: for the first coefficient and for all others.
    const STEPS: [&'static [i16; 256]; 2];

    /// The nearest sample to a value.
    fn clipped(value: i32) -> Self;

    /// The rounded mean of two samples.
    fn mean(self, other: Self) -> Self;

    /// The sums of the products of taps and samples for the samples of a row, `lines` being those that belong to each of the taps.
    fn filtered<const W: usize>(lines: [&[Self; W]; TAPS], taps: &[i16; TAPS], to: &mut [Self; W]);

    fn widened(samples: &[Self; LANES]) -> i16x8;
    /// The nearest samples to the values.
    fn narrowed(values: i16x8) -> [Self; LANES];

    /// Samples of 8 bits for those who only want a rough look.
    fn bytes(samples: &[Self]) -> Cow<'_, [u8]>;

    #[cfg(test)]
    fn append_bytes(samples: &[Self], bytes: &mut Vec<u8>);

    fn sad(a: Block<Self>, b: Block<Self>, size: (usize, usize), limit: u32) -> u32;
    fn satd(a: Block<Self>, b: Block<Self>, size: (usize, usize)) -> u32;
    fn satd_of_any(a: Block<Self>, b: Block<Self>, size: (usize, usize)) -> u32;
    fn residual(a: Block<Self>, b: Block<Self>, size: (usize, usize), out: &mut [i16]) -> u32;
}

macro_rules! use_kernels {
    ($($module:ident)::+) => {
        #[inline]
        fn sad(a: Block<Self>, b: Block<Self>, size: (usize, usize), limit: u32) -> u32 {
            $($module)::+::sad(a, b, size, limit)
        }

        #[inline]
        fn satd(a: Block<Self>, b: Block<Self>, size: (usize, usize)) -> u32 {
            $($module)::+::satd(a, b, size)
        }

        #[inline]
        fn satd_of_any(a: Block<Self>, b: Block<Self>, size: (usize, usize)) -> u32 {
            $($module)::+::satd_of_any(a, b, size)
        }

        #[inline]
        fn residual(a: Block<Self>, b: Block<Self>, size: (usize, usize), out: &mut [i16]) -> u32 {
            $($module)::+::residual(a, b, size, out)
        }
    };
}

impl Pixel for u8 {
    const DEPTH: u32 = BYTE_BITS;
    const STEPS: [&'static [i16; 256]; 2] = [&DC_QUANTIZERS[0], &AC_QUANTIZERS[0]];

    #[inline(always)]
    fn clipped(value: i32) -> Self {
        value.clamp(0, Self::HIGHEST) as Self
    }

    #[inline(always)]
    fn mean(self, other: Self) -> Self {
        (u16::from(self) + u16::from(other)).div_ceil(2) as Self
    }

    #[inline(always)]
    fn filtered<const W: usize>(lines: [&[Self; W]; TAPS], taps: &[i16; TAPS], to: &mut [Self; W]) {
        let mut sums = [BIAS + (1 << (FILTER_BITS - 1)); W];
        for (line, &tap) in lines.into_iter().zip(taps) {
            for (sum, &sample) in sums.iter_mut().zip(line) {
                *sum = sum.wrapping_add(u16::from(sample).wrapping_mul(tap as u16));
            }
        }
        for (to, sum) in to.iter_mut().zip(sums) {
            *to = ((sum >> FILTER_BITS) as i16 - (BIAS >> FILTER_BITS) as i16).clamp(0, 255) as Self;
        }
    }

    #[inline(always)]
    fn widened(samples: &[Self; LANES]) -> i16x8 {
        let mut bytes = [0; 2 * LANES];
        bytes[..LANES].copy_from_slice(samples);
        i16x8::from_u8x16_low(u8x16::from(bytes))
    }

    #[inline(always)]
    fn narrowed(values: i16x8) -> [Self; LANES] {
        let bytes = u8x16::narrow_i16x8(values, values).to_array();
        std::array::from_fn(|lane| bytes[lane])
    }

    fn bytes(samples: &[Self]) -> Cow<'_, [u8]> {
        samples.into()
    }

    #[cfg(test)]
    fn append_bytes(samples: &[Self], bytes: &mut Vec<u8>) {
        bytes.extend_from_slice(samples);
    }

    use_kernels!(kernels);
}

impl Pixel for u16 {
    const DEPTH: u32 = DEEP_BITS;
    const STEPS: [&'static [i16; 256]; 2] = [&DC_QUANTIZERS[1], &AC_QUANTIZERS[1]];

    #[inline(always)]
    fn clipped(value: i32) -> Self {
        value.clamp(0, Self::HIGHEST) as Self
    }

    #[inline(always)]
    fn mean(self, other: Self) -> Self {
        (self + other).div_ceil(2)
    }

    #[inline(always)]
    fn filtered<const W: usize>(lines: [&[Self; W]; TAPS], taps: &[i16; TAPS], to: &mut [Self; W]) {
        let mut sums = [1 << (FILTER_BITS - 1); W];
        for (line, &tap) in lines.into_iter().zip(taps) {
            for (sum, &sample) in sums.iter_mut().zip(line) {
                *sum += i32::from(sample) * i32::from(tap);
            }
        }
        for (to, sum) in to.iter_mut().zip(sums) {
            *to = Self::clipped(sum >> FILTER_BITS);
        }
    }

    #[inline(always)]
    fn widened(samples: &[Self; LANES]) -> i16x8 {
        i16x8::from_array(samples.map(|sample| sample as i16))
    }

    #[inline(always)]
    fn narrowed(values: i16x8) -> [Self; LANES] {
        values.to_array().map(|value| Self::clipped(value.into()))
    }

    fn bytes(samples: &[Self]) -> Cow<'_, [u8]> {
        let bytes: Vec<u8> = samples
            .iter()
            .map(|&sample| (sample >> Self::MORE_BITS) as u8)
            .collect();
        bytes.into()
    }

    #[cfg(test)]
    fn append_bytes(samples: &[Self], bytes: &mut Vec<u8>) {
        bytes.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
    }

    use_kernels!(kernels::deep);
}
