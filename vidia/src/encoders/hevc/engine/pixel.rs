//! What differs between samples of 8 and of 10 bits.

use std::borrow::Cow;

use crate::{
    decoders::hevc::steps::Sample,
    encoders::{
        common::steady,
        hevc::engine::{
            kernels::{self, Samples, Size, deep},
            sao::{self, EdgeTallies},
        },
    },
};

const BYTE_BITS: u32 = 8;
const DEEP_BITS: u32 = 10;

/// A sample of one of the depths that are encoded. The functions over blocks are described in [`kernels`].
pub trait Pixel: Sample + steady::Sample {
    const DEPTH: u32;
    /// Beyond those of a byte.
    const MORE_BITS: u32 = Self::DEPTH - BYTE_BITS;
    /// What one step of a sample of 8 bits is.
    const STEP: f64 = (1 << Self::MORE_BITS) as f64;
    /// Squared errors are so much larger than for 8 bits.
    const ERROR_SCALE: f64 = Self::STEP * Self::STEP;
    /// Largest offset of the sample adaptive filter, `cMax` of table 9-46.
    const MAX_OFFSET: i32 = (1 << (Self::DEPTH - 5)) - 1;

    /// The nearest sample to a value.
    #[inline(always)]
    fn clipped(value: i32) -> Self {
        Self::new(value.clamp(0, (1 << Self::DEPTH) - 1))
    }

    fn moved(self, offset: i16) -> Self;

    /// The sample between the fourth and the fifth one, table 8-11.
    fn half(around: [Self; 8]) -> Self;

    /// Rounded up.
    fn mean(self, other: Self) -> Self;

    /// The difference of two samples, or as much of it that 64 of them can be added.
    fn small_difference(self, other: Self) -> i16;

    /// The mean with 8 bits.
    #[inline(always)]
    fn mean_byte(samples: [Self; 4]) -> u8 {
        let shift = 2 + Self::MORE_BITS;
        let sum: i32 = samples.into_iter().map(Sample::get).sum();
        ((sum + (1 << (shift - 1))) >> shift).min(i32::from(u8::MAX)) as u8
    }

    /// Samples cut to 8 bits.
    fn narrowed(samples: &[Self]) -> Cow<'_, [u8]>;

    #[cfg(test)]
    fn append_bytes(samples: &[Self], bytes: &mut Vec<u8>);

    /// Described in [`sao::add_edges`].
    fn add_edges(source: &[Self], around: [&[Self]; 3], tallies: &mut EdgeTallies) {
        sao::add_edges(source, around, tallies);
    }

    fn squared_error(one: Samples<Self>, other: Samples<Self>, size: Size) -> u32;
    fn squared_error_of_rows(one: &[Self], other: &[Self]) -> u32;
    fn difference_to_mean(source: Samples<Self>, blocks: [Option<Samples<Self>>; 3], size: Size) -> u32;
    fn transformed_difference(one: Samples<Self>, other: Samples<Self>, size: Size) -> u32;
    fn residual(source: Samples<Self>, prediction: Samples<Self>, size: Size, output: &mut [i16]);
    fn add(prediction: &[Self], residual: &[i16], output: &mut [Self]);

    /// Sum of the absolute differences.
    fn difference(one: Samples<Self>, other: Samples<Self>, size: Size) -> u32;
}

macro_rules! use_kernels {
    ($($module:ident)::+) => {
        #[inline]
        fn squared_error(one: Samples<Self>, other: Samples<Self>, size: Size) -> u32 {
            $($module)::+::squared_error(one, other, size)
        }

        #[inline]
        fn squared_error_of_rows(one: &[Self], other: &[Self]) -> u32 {
            $($module)::+::squared_error_of_rows(one, other)
        }

        #[inline]
        fn difference(one: Samples<Self>, other: Samples<Self>, size: Size) -> u32 {
            $($module)::+::difference(one, other, size)
        }

        #[inline]
        fn difference_to_mean(source: Samples<Self>, blocks: [Option<Samples<Self>>; 3], size: Size) -> u32 {
            $($module)::+::difference_to_mean(source, blocks, size)
        }

        #[inline]
        fn transformed_difference(one: Samples<Self>, other: Samples<Self>, size: Size) -> u32 {
            $($module)::+::transformed_difference(one, other, size)
        }

        #[inline]
        fn residual(source: Samples<Self>, prediction: Samples<Self>, size: Size, output: &mut [i16]) {
            $($module)::+::residual(source, prediction, size, output);
        }

        #[inline]
        fn add(prediction: &[Self], residual: &[i16], output: &mut [Self]) {
            $($module)::+::add(prediction, residual, output);
        }
    };
}

impl Pixel for u8 {
    const DEPTH: u32 = BYTE_BITS;

    fn narrowed(samples: &[Self]) -> Cow<'_, [u8]> {
        samples.into()
    }

    fn add_edges(source: &[Self], around: [&[Self]; 3], tallies: &mut EdgeTallies) {
        kernels::add_edges(source, around, tallies);
    }

    #[inline(always)]
    fn half(around: [Self; 8]) -> Self {
        let [a, b, c, d, e, f, g, h] = around;
        let sum = |one: Self, other: Self| i16::from(one) + i16::from(other);
        ((40 * sum(d, e) - 11 * sum(c, f) + 4 * sum(b, g) - sum(a, h) + 32) >> 6).clamp(0, 255) as Self
    }

    #[inline(always)]
    fn mean(self, other: Self) -> Self {
        ((u16::from(self) + u16::from(other) + 1) >> 1) as Self
    }

    #[inline(always)]
    fn moved(self, offset: i16) -> Self {
        (i16::from(self) + offset).clamp(0, 255) as Self
    }

    #[inline(always)]
    fn small_difference(self, other: Self) -> i16 {
        i16::from(self) - i16::from(other)
    }

    #[cfg(test)]
    fn append_bytes(samples: &[Self], bytes: &mut Vec<u8>) {
        bytes.extend_from_slice(samples);
    }

    use_kernels!(kernels);
}

impl Pixel for u16 {
    const DEPTH: u32 = DEEP_BITS;

    fn narrowed(samples: &[Self]) -> Cow<'_, [u8]> {
        samples.iter().map(|sample| (sample >> Self::MORE_BITS) as u8).collect()
    }

    #[inline(always)]
    fn half(around: [Self; 8]) -> Self {
        let [a, b, c, d, e, f, g, h] = around;
        let sum = |one: Self, other: Self| i32::from(one) + i32::from(other);
        let sum = 40 * sum(d, e) - 11 * sum(c, f) + 4 * sum(b, g) - sum(a, h);
        ((sum + 32) >> 6).clamp(0, i32::from(deep::HIGHEST)) as Self
    }

    #[inline(always)]
    fn mean(self, other: Self) -> Self {
        (self + other + 1) >> 1
    }

    #[inline(always)]
    fn moved(self, offset: i16) -> Self {
        (self as i16 + offset).clamp(0, deep::HIGHEST) as Self
    }

    #[inline(always)]
    fn small_difference(self, other: Self) -> i16 {
        const MOST: i16 = i16::MAX / 64;
        (self as i16 - other as i16).clamp(-MOST, MOST)
    }

    #[cfg(test)]
    fn append_bytes(samples: &[Self], bytes: &mut Vec<u8>) {
        bytes.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
    }

    use_kernels!(kernels::deep);
}
