//! What differs between samples of 8 and of 10 bits.

#![allow(
    clippy::inline_always,
    clippy::allow_attributes,
    reason = "only code that is inlined into a function with target features is compiled for them"
)]

use std::borrow::Cow;

use super::{
    motion::Filtered,
    tables::{DQ_TBL_8, DQ_TBL_10},
};
use crate::encoders::common::{
    kernels::{self, Block},
    steady::Sample,
};

const BYTE_BITS: u32 = 8;
const DEEP_BITS: u32 = 10;

/// A sample of one of the depths that are encoded. The functions over blocks are described in [`kernels`].
pub trait Pixel: Sample + Filtered + 'static {
    const DEPTH: u32;
    /// Beyond those of a byte.
    const MORE_BITS: u32 = Self::DEPTH - BYTE_BITS;
    const HIGHEST: i32 = (1 << Self::DEPTH) - 1;
    const MIDDLE: i32 = 1 << (Self::DEPTH - 1);
    /// The steps of the quantiser for the first coefficient and the others, by its index.
    const STEPS: &'static [[u16; 2]; 256];
    /// Coefficients and the numbers in the transform of rows go from here to as far above zero.
    const LEAST_COEFFICIENT: i32 = -1 << (Self::DEPTH + 7);
    /// Taken off predictions that are averaged, so that they fit into 16 bits.
    const HALF_BIAS: i16;

    fn get(self) -> i32;
    /// The sample with a value that is known to be in range.
    fn cut(value: i32) -> Self;

    /// The nearest sample to a value.
    #[inline(always)]
    fn clipped(value: i32) -> Self {
        Self::cut(value.clamp(0, Self::HIGHEST))
    }

    /// The mean of two samples, rounded down.
    fn midpoint_down(self, other: Self) -> Self;

    /// The mean of two predictions with the bits that they have more.
    fn mean_of_halves<const EXTRA_BITS: u32>(first: i16, second: i16) -> Self;

    /// Samples of 8 bits for those who only want a rough look.
    fn bytes(samples: &[Self]) -> Cow<'_, [u8]>;

    #[cfg(test)]
    fn append_bytes(samples: &[Self], bytes: &mut Vec<u8>);

    fn sad(a: Block<Self>, b: Block<Self>, size: (usize, usize), limit: u32) -> u32;
    fn satd(a: Block<Self>, b: Block<Self>, size: (usize, usize)) -> u32;
    fn satd_of_any(a: Block<Self>, b: Block<Self>, size: (usize, usize)) -> u32;
    fn satd_of_average(source: Block<Self>, first: Block<Self>, second: Block<Self>, size: (usize, usize)) -> u32;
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
        fn satd_of_average(source: Block<Self>, first: Block<Self>, second: Block<Self>, size: (usize, usize)) -> u32 {
            $($module)::+::satd_of_average(source, first, second, size)
        }

        #[inline]
        fn residual(a: Block<Self>, b: Block<Self>, size: (usize, usize), out: &mut [i16]) -> u32 {
            $($module)::+::residual(a, b, size, out)
        }
    };
}

impl Pixel for u8 {
    const DEPTH: u32 = BYTE_BITS;
    const STEPS: &'static [[u16; 2]; 256] = &DQ_TBL_8;
    const HALF_BIAS: i16 = 0;

    #[inline(always)]
    fn get(self) -> i32 {
        self.into()
    }

    #[inline(always)]
    fn cut(value: i32) -> Self {
        value as Self
    }

    #[inline(always)]
    fn midpoint_down(self, other: Self) -> Self {
        self.midpoint(other)
    }

    #[inline(always)]
    fn mean_of_halves<const EXTRA_BITS: u32>(first: i16, second: i16) -> Self {
        ((first + second + (1 << EXTRA_BITS)) >> (EXTRA_BITS + 1)).clamp(0, 255) as Self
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
    const STEPS: &'static [[Self; 2]; 256] = &DQ_TBL_10;
    const HALF_BIAS: i16 = 1 << 13;

    #[inline(always)]
    fn get(self) -> i32 {
        self.into()
    }

    #[inline(always)]
    fn cut(value: i32) -> Self {
        value as Self
    }

    #[inline(always)]
    fn midpoint_down(self, other: Self) -> Self {
        self.midpoint(other)
    }

    #[inline(always)]
    fn mean_of_halves<const EXTRA_BITS: u32>(first: i16, second: i16) -> Self {
        let sum = i32::from(first) + i32::from(second) + 2 * i32::from(Self::HALF_BIAS);
        Self::clipped((sum + (1 << EXTRA_BITS)) >> (EXTRA_BITS + 1))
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
