//! Turns the numbers of a channel into its samples: up to three long filters, then short ones that also look at the other channel.

use alloc::vec::Vec;

use super::{
    Level, Version,
    filter::{Coefficient, Filter, is_negative},
};

/// How the encoder computed. Its sums have 32 bits and drop what does not fit, except for samples of 32 bits.
pub(super) trait Arithmetic: Send + core::fmt::Debug + 'static {
    type Coefficient: Coefficient;

    /// Brings a stored number into its range.
    fn fit(number: i64) -> i64;
    /// Brings a sum of products into its range.
    fn fit_sum(sum: i64) -> i64;
}

const fn lowest_32_bits(number: i64) -> i64 {
    number as i32 as i64
}

#[derive(Debug)]
pub(super) struct Usual;

impl Arithmetic for Usual {
    type Coefficient = i16;

    #[inline(always)]
    fn fit(number: i64) -> i64 {
        lowest_32_bits(number)
    }

    #[inline(always)]
    fn fit_sum(sum: i64) -> i64 {
        lowest_32_bits(sum)
    }
}

/// For a while the encoder added up products of 24 bits without a limit, which files do not tell.
#[derive(Debug)]
pub(super) struct Interim;

impl Arithmetic for Interim {
    type Coefficient = i16;

    #[inline(always)]
    fn fit(number: i64) -> i64 {
        lowest_32_bits(number)
    }

    #[inline(always)]
    fn fit_sum(sum: i64) -> i64 {
        sum
    }
}

/// For samples of 32 bits.
#[derive(Debug)]
pub(super) struct Wide;

impl Arithmetic for Wide {
    type Coefficient = i32;

    #[inline(always)]
    fn fit(number: i64) -> i64 {
        number
    }

    #[inline(always)]
    fn fit_sum(sum: i64) -> i64 {
        sum
    }
}

/// The part of the last sample that is taken away from the next one, 31/32 of it.
#[inline(always)]
fn fading<A: Arithmetic>(last: i32) -> i64 {
    A::fit(i64::from(last) * 31) >> 5
}

/// A short filter over the last number and the changes before it.
#[derive(Debug, Clone, Copy)]
struct Short<const N: usize> {
    coefficients: [i64; N],
    /// The last number, then the changes from one to the next, the newest first.
    numbers: [i64; N],
    steps: [i64; N],
}

impl<const N: usize> Short<N> {
    /// `step_of_zero` belongs to the silence in front of the frame.
    const fn new(coefficients: [i64; N], step_of_zero: i64) -> Self {
        Self {
            coefficients,
            numbers: [0; N],
            steps: [step_of_zero; N],
        }
    }

    #[inline(always)]
    fn push(&mut self, number: i64, fit: impl Fn(i64) -> i64, step: impl Fn(i64) -> i64) {
        let change = fit(number.wrapping_sub(self.numbers[0]));
        self.numbers.copy_within(1..N - 1, 2);
        self.steps.copy_within(1..N - 1, 2);
        self.numbers[1] = change;
        self.numbers[0] = number;
        self.steps[1] = step(change);
        self.steps[0] = step(number);
    }

    #[inline(always)]
    fn product_sum(&self) -> i64 {
        let both = self.coefficients.iter().zip(&self.numbers);
        both.fold(0, |sum, (&coefficient, &number)| {
            sum.wrapping_add(coefficient.wrapping_mul(number))
        })
    }

    #[inline(always)]
    fn learn(&mut self, direction: i64) {
        for (coefficient, step) in self.coefficients.iter_mut().zip(&self.steps) {
            *coefficient += step * direction;
        }
    }
}

#[derive(Debug)]
pub(super) struct Prediction<A: Arithmetic> {
    /// In the order in which they are undone.
    filters: Vec<Filter<A::Coefficient>>,
    /// The channel is predicted from itself only, with sums of another scale.
    is_old: bool,
    own: Short<4>,
    other: Short<5>,
    last_number: i64,
    last_sample: i32,
    last_other: i32,
}

impl<A: Arithmetic> Prediction<A> {
    /// Of the filter over the own numbers.
    const FIRST: [i64; 4] = [360, 317, -109, 98];
    /// Zeros count like positive numbers in old versions.
    const OLD_STEP_OF_ZERO: i64 = -1;

    pub(super) fn new(level: Level, version: Version) -> Self {
        let new = |&(length, shift): &(usize, u32)| Filter::new(length, shift, version);
        let is_old = version < Version::NEW_PREDICTION;
        Self {
            filters: level.filters().iter().map(new).collect(),
            is_old,
            own: Self::first(is_old),
            other: Short::new([0; 5], 0),
            last_number: 0,
            last_sample: 0,
            last_other: 0,
        }
    }

    const fn first(is_old: bool) -> Short<4> {
        Short::new(Self::FIRST, if is_old { Self::OLD_STEP_OF_ZERO } else { 0 })
    }

    pub(super) const fn last_sample(&self) -> i32 {
        self.last_sample
    }

    pub(super) fn reset(&mut self) {
        for filter in &mut self.filters {
            filter.reset();
        }
        self.own = Self::first(self.is_old);
        self.other = Short::new([0; 5], 0);
        self.last_number = 0;
        self.last_sample = 0;
        self.last_other = 0;
    }

    /// The next sample. `other` is the newest one of the other channel.
    #[inline(always)]
    pub(super) fn undo(&mut self, number: i64, other: i32) -> i32 {
        let mut number = A::fit(number);
        for filter in &mut self.filters {
            number = filter.undo(number, A::fit, A::fit_sum);
        }

        let predicted = if self.is_old {
            let step = |number| if is_negative(number) { 1 } else { Self::OLD_STEP_OF_ZERO };
            self.own.push(self.last_number, A::fit, step);
            A::fit_sum(self.own.product_sum()) >> 9
        } else {
            let step = |number| match number {
                0 => 0,
                _ if is_negative(number) => 1,
                _ => -1,
            };
            self.own.push(self.last_number, A::fit, step);
            let faded = A::fit(i64::from(other).wrapping_sub(fading::<A>(self.last_other)));
            self.last_other = other;
            self.other.push(faded, A::fit, step);
            let other = A::fit_sum(self.other.product_sum()) >> 1;
            A::fit_sum(A::fit_sum(self.own.product_sum()).wrapping_add(other)) >> 10
        };
        let result = A::fit(number.wrapping_add(predicted));
        let direction = -number.signum();
        self.own.learn(direction);
        self.other.learn(direction);

        self.last_number = result;
        self.last_sample = result.wrapping_add(fading::<A>(self.last_sample)) as i32;
        self.last_sample
    }
}
