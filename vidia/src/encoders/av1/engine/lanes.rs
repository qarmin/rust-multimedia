//! Numbers of eight lines that are worked on at once.

#![allow(
    clippy::inline_always,
    clippy::allow_attributes,
    reason = "only code that is inlined into a function with target features is compiled for them"
)]

use std::ops::{Add, Mul, MulAssign, Neg, Shr, Sub};

pub const LANES: usize = 8;

#[derive(Clone, Copy, Default)]
pub struct Lanes(pub [i32; LANES]);

impl Lanes {
    #[inline(always)]
    fn each(self, change: impl Fn(i32) -> i32) -> Self {
        Self(self.0.map(change))
    }

    #[inline(always)]
    fn with(self, other: Self, join: impl Fn(i32, i32) -> i32) -> Self {
        Self(std::array::from_fn(|lane| join(self.0[lane], other.0[lane])))
    }

    #[inline(always)]
    pub fn clamp(self, low: i32, high: i32) -> Self {
        self.each(|value| value.max(low).min(high))
    }
}

impl Add for Lanes {
    type Output = Self;

    #[inline(always)]
    fn add(self, other: Self) -> Self {
        self.with(other, i32::wrapping_add)
    }
}

impl Sub for Lanes {
    type Output = Self;

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        self.with(other, i32::wrapping_sub)
    }
}

impl Add<i32> for Lanes {
    type Output = Self;

    #[inline(always)]
    fn add(self, value: i32) -> Self {
        self.each(|lane| lane.wrapping_add(value))
    }
}

impl Mul<i32> for Lanes {
    type Output = Self;

    #[inline(always)]
    fn mul(self, factor: i32) -> Self {
        self.each(|lane| lane.wrapping_mul(factor))
    }
}

impl Mul<Lanes> for i32 {
    type Output = Lanes;

    #[inline(always)]
    fn mul(self, lanes: Lanes) -> Lanes {
        lanes * self
    }
}

impl MulAssign<i32> for Lanes {
    #[inline(always)]
    fn mul_assign(&mut self, factor: i32) {
        *self = *self * factor;
    }
}

impl Shr<i32> for Lanes {
    type Output = Self;

    #[inline(always)]
    fn shr(self, bits: i32) -> Self {
        self.each(|lane| lane >> bits)
    }
}

impl Neg for Lanes {
    type Output = Self;

    #[inline(always)]
    fn neg(self) -> Self {
        self.each(i32::wrapping_neg)
    }
}
