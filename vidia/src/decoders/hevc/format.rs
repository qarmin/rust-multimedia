//! Types of samples and coefficients for the depths of a stream.

use std::{fmt::Debug, ops::AddAssign};

use crate::decoders::common::media::Plane;

pub trait Sample: Copy + Default + Debug + PartialEq + Send + Sync + 'static {
    /// Of a value in range.
    fn new(value: i32) -> Self;
    fn get(self) -> i32;
    fn plane(samples: Vec<Self>, depth: u32) -> Plane;
    fn is_above(self, other: Self) -> bool;
    /// The value itself or zero.
    fn when(self, condition: bool) -> Self;
    fn or(self, other: Self) -> Self;
    /// How many bands a sample lies behind `first`, all of which have `1 << shift` values; they go round.
    fn band(self, shift: u32, first: Self) -> Self;
    /// Adds and takes away without leaving the range from zero to `highest`.
    fn changed(self, up: Self, down: Self, highest: Self) -> Self;
    /// The samples themselves if they are bytes.
    fn bytes(_: &[Self]) -> Option<&[u8]> {
        None
    }
    fn bytes_mut(_: &mut [Self]) -> Option<&mut [u8]> {
        None
    }
    /// The samples themselves if they take 16 bits.
    fn words(_: &[Self]) -> Option<&[u16]> {
        None
    }
}

macro_rules! sample_operations {
    () => {
        #[inline(always)]
        fn is_above(self, other: Self) -> bool {
            self > other
        }

        #[inline(always)]
        fn when(self, condition: bool) -> Self {
            if condition { self } else { 0 }
        }

        #[inline(always)]
        fn or(self, other: Self) -> Self {
            self | other
        }

        #[inline(always)]
        fn band(self, shift: u32, first: Self) -> Self {
            const LAST_BAND: u8 = 31;
            (self >> shift).wrapping_sub(first) & Self::from(LAST_BAND)
        }

        #[inline(always)]
        fn changed(self, up: Self, down: Self, highest: Self) -> Self {
            self.saturating_add(up).min(highest).saturating_sub(down)
        }
    };
}

impl Sample for u8 {
    #[inline(always)]
    fn new(value: i32) -> Self {
        value as Self
    }

    #[inline(always)]
    fn get(self) -> i32 {
        i32::from(self)
    }

    fn plane(samples: Vec<Self>, _: u32) -> Plane {
        Plane::U8(samples)
    }

    fn bytes(samples: &[Self]) -> Option<&[u8]> {
        Some(samples)
    }

    fn bytes_mut(samples: &mut [Self]) -> Option<&mut [u8]> {
        Some(samples)
    }

    sample_operations!();
}

impl Sample for u16 {
    #[inline(always)]
    fn new(value: i32) -> Self {
        value as Self
    }

    #[inline(always)]
    fn get(self) -> i32 {
        i32::from(self)
    }

    fn plane(samples: Vec<Self>, depth: u32) -> Plane {
        // extended precision comes with small samples as well
        if depth == u8::BITS {
            Plane::U8(samples.into_iter().map(|sample| sample as u8).collect())
        } else {
            Plane::U16(samples)
        }
    }

    fn words(samples: &[Self]) -> Option<&[u16]> {
        Some(samples)
    }

    sample_operations!();
}

/// Coefficients, residuals and predictions before they are rounded.
pub trait Level: Copy + Default + Debug + PartialEq + Send + Sync + 'static {
    /// Sums of products with the factors of transforms.
    type Sum: Copy + Default + AddAssign;

    /// Of a value in range.
    fn new(value: i32) -> Self;
    fn saturate(value: i64) -> Self;
    fn get(self) -> i32;
    fn times(self, factor: i32) -> Self::Sum;
    fn add(first: Self::Sum, second: Self::Sum) -> Self::Sum;
    fn subtract(first: Self::Sum, second: Self::Sum) -> Self::Sum;
    /// Rounds and limits a sum, `lowest` and `highest` stand for the range of coefficients.
    fn round(sum: Self::Sum, shift: u32, lowest: i32, highest: i32) -> Self;
    /// Adds values of predictions. A sum outside of the range of the type stays at its end, far beyond all samples.
    fn plus(self, other: Self) -> Self;
    fn shifted(self, shift: u32) -> Self;
    fn limited(self, highest: Self) -> Self;
    /// The values themselves if they take 16 bits.
    fn words(_: &[Self]) -> Option<&[i16]> {
        None
    }
    fn words_mut(_: &mut [Self]) -> Option<&mut [i16]> {
        None
    }
}

macro_rules! level_operations {
    () => {
        #[inline(always)]
        fn plus(self, other: Self) -> Self {
            self.saturating_add(other)
        }

        #[inline(always)]
        fn shifted(self, shift: u32) -> Self {
            self >> shift
        }

        #[inline(always)]
        fn limited(self, highest: Self) -> Self {
            self.clamp(0, highest)
        }
    };
}

impl Level for i16 {
    type Sum = i32;

    #[inline(always)]
    fn new(value: i32) -> Self {
        value as Self
    }

    #[inline(always)]
    fn saturate(value: i64) -> Self {
        value.clamp(i64::from(Self::MIN), i64::from(Self::MAX)) as Self
    }

    #[inline(always)]
    fn get(self) -> i32 {
        i32::from(self)
    }

    #[inline(always)]
    fn times(self, factor: i32) -> i32 {
        i32::from(self) * factor
    }

    #[inline(always)]
    fn add(first: i32, second: i32) -> i32 {
        first.wrapping_add(second)
    }

    #[inline(always)]
    fn subtract(first: i32, second: i32) -> i32 {
        first.wrapping_sub(second)
    }

    #[inline(always)]
    fn round(sum: i32, shift: u32, _: i32, _: i32) -> Self {
        (sum.wrapping_add(1 << (shift - 1)) >> shift).clamp(i32::from(Self::MIN), i32::from(Self::MAX)) as Self
    }

    fn words(values: &[Self]) -> Option<&[i16]> {
        Some(values)
    }

    fn words_mut(values: &mut [Self]) -> Option<&mut [i16]> {
        Some(values)
    }

    level_operations!();
}

impl Level for i32 {
    type Sum = i64;

    #[inline(always)]
    fn new(value: i32) -> Self {
        value
    }

    #[inline(always)]
    fn saturate(value: i64) -> Self {
        value.clamp(i64::from(Self::MIN), i64::from(Self::MAX)) as Self
    }

    #[inline(always)]
    fn get(self) -> i32 {
        self
    }

    #[inline(always)]
    fn times(self, factor: i32) -> i64 {
        i64::from(self) * i64::from(factor)
    }

    #[inline(always)]
    fn add(first: i64, second: i64) -> i64 {
        first.wrapping_add(second)
    }

    #[inline(always)]
    fn subtract(first: i64, second: i64) -> i64 {
        first.wrapping_sub(second)
    }

    #[inline(always)]
    fn round(sum: i64, shift: u32, lowest: i32, highest: i32) -> Self {
        (sum.wrapping_add(1 << (shift - 1)) >> shift).clamp(i64::from(lowest), i64::from(highest)) as Self
    }

    level_operations!();
}

/// What a picture is made of.
pub trait Format: Send + Sync + 'static {
    type Sample: Sample;
    type Level: Level;
}

/// 8 bits
pub struct Narrow;
/// 9 to 12 bits
pub struct Deep;
/// More bits, or coefficients of more than 16 bits
pub struct Extended;

impl Format for Narrow {
    type Level = i16;
    type Sample = u8;
}

impl Format for Deep {
    type Level = i16;
    type Sample = u16;
}

impl Format for Extended {
    type Level = i32;
    type Sample = u16;
}
