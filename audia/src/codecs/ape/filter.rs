//! Long filters that learn from the signs of the numbers: every coefficient moves towards what would have made the last number smaller.
#![expect(
    clippy::indexing_slicing,
    reason = "the place of the next number is moved back before it leaves the lists"
)]

use alloc::{vec, vec::Vec};

use super::Version;

/// Numbers that stay in memory behind those that a filter needs, so that they are only moved now and then.
const ROOM: usize = 512;

/// A coefficient and the sum of its products.
pub(super) trait Coefficient: Copy + Default + Send + core::fmt::Debug {
    fn product_sum(coefficients: &[Self], numbers: &[i16]) -> i64;
    /// Adds or subtracts the steps.
    fn learn(coefficients: &mut [Self], steps: &[i16], is_up: bool);
}

macro_rules! product_sum {
    ($coefficients:ident, $numbers:ident, $sum:ty) => {
        $coefficients
            .iter()
            .zip($numbers)
            .fold(0, |sum: $sum, (&coefficient, &number)| {
                sum.wrapping_add(i32::from(coefficient).wrapping_mul(i32::from(number)).into())
            })
            .into()
    };
}

impl Coefficient for i16 {
    #[inline(always)]
    fn product_sum(coefficients: &[Self], numbers: &[i16]) -> i64 {
        product_sum!(coefficients, numbers, i32)
    }

    #[inline(always)]
    fn learn(coefficients: &mut [Self], steps: &[i16], is_up: bool) {
        let both = coefficients.iter_mut().zip(steps);
        if is_up {
            both.for_each(|(to, &step)| *to = to.wrapping_add(step));
        } else {
            both.for_each(|(to, &step)| *to = to.wrapping_sub(step));
        }
    }
}

/// For samples of 32 bits.
impl Coefficient for i32 {
    #[inline(always)]
    fn product_sum(coefficients: &[Self], numbers: &[i16]) -> i64 {
        product_sum!(coefficients, numbers, i64)
    }

    #[inline(always)]
    fn learn(coefficients: &mut [Self], steps: &[i16], is_up: bool) {
        let both = coefficients.iter_mut().zip(steps);
        if is_up {
            both.for_each(|(to, &step)| *to = to.wrapping_add(step.into()));
        } else {
            both.for_each(|(to, &step)| *to = to.wrapping_sub(step.into()));
        }
    }
}

#[derive(Debug)]
pub(super) struct Filter<C> {
    shift: u32,
    /// Steps are always the same size, not by how far a number is from the mean.
    is_old: bool,
    coefficients: Vec<C>,
    numbers: Vec<i16>,
    steps: Vec<i16>,
    /// Where the next number goes.
    next: usize,
    mean: i64,
}

impl<C: Coefficient> Filter<C> {
    pub(super) fn new(length: usize, shift: u32, version: Version) -> Self {
        Self {
            shift,
            is_old: version < Version::NEW_STEPS,
            coefficients: vec![C::default(); length],
            numbers: vec![0; length + ROOM],
            steps: vec![0; length + ROOM],
            next: length,
            mean: 0,
        }
    }

    pub(super) fn reset(&mut self) {
        self.coefficients.fill(C::default());
        self.numbers.fill(0);
        self.steps.fill(0);
        self.next = self.coefficients.len();
        self.mean = 0;
    }

    /// `fit` brings a sum into the range of numbers that the encoder had.
    #[inline(always)]
    pub(super) fn undo(&mut self, number: i64, fit: impl Fn(i64) -> i64, fit_sum: impl Fn(i64) -> i64) -> i64 {
        let length = self.coefficients.len();
        if self.next == self.numbers.len() {
            self.numbers.copy_within(ROOM.., 0);
            self.steps.copy_within(ROOM.., 0);
            self.next = length;
        }
        let used = self.next - length..self.next;
        let sum = C::product_sum(&self.coefficients, &self.numbers[used.clone()]);
        let rounded = fit_sum(sum.wrapping_add(1 << (self.shift - 1)));
        let result = fit(number.wrapping_add(rounded >> self.shift));
        if number != 0 {
            C::learn(&mut self.coefficients, &self.steps[used], number < 0);
        }

        let (step, places) = if self.is_old {
            (Self::old_step(result), [4, 8].as_slice())
        } else {
            (self.step(result, fit), [1, 2, 8].as_slice())
        };
        self.steps[self.next] = step;
        for place in places {
            self.steps[self.next - place] >>= 1;
        }
        self.numbers[self.next] = result.clamp(i16::MIN.into(), i16::MAX.into()) as i16;
        self.next += 1;
        result
    }

    #[inline(always)]
    fn step(&mut self, result: i64, fit: impl Fn(i64) -> i64) -> i16 {
        const SLOWNESS: i64 = 16;
        let size = fit(result.wrapping_abs());
        let step = if size > fit(self.mean.wrapping_mul(3)) {
            32
        } else if size > fit(self.mean.wrapping_mul(4)) / 3 {
            16
        } else if size > 0 {
            8
        } else {
            0
        };
        self.mean += fit(size.wrapping_sub(self.mean)) / SLOWNESS;
        if is_negative(result) { step } else { -step }
    }

    const fn old_step(result: i64) -> i16 {
        const STEP: i16 = 4;
        match result {
            0 => 0,
            _ if is_negative(result) => STEP,
            _ => -STEP,
        }
    }
}

/// Only the lowest 32 bits count, also where numbers have more of them.
#[inline(always)]
pub(super) const fn is_negative(number: i64) -> bool {
    (number as i32) < 0
}
