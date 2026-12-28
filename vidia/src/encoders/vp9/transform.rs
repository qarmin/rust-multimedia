//! Inverse transforms, VP9 bitstream specification, section 8.7.
//!
//! Every step works on several rows or columns at once, which the compiler turns into vector instructions.

#![expect(
    clippy::inline_always,
    clippy::many_single_char_names,
    reason = "the steps only become vector instructions when they end up in one loop; the elements of a transform have no better names than those in the specification"
)]

use crate::encoders::vp9::{
    pixel::Pixel,
    types::{TransformSize, TransformType},
};

const ROUNDING_BITS: u32 = 14;
/// Rows or columns transformed at once.
const LANES: usize = 8;

/// 16384 times the cosine of the index in 64ths of half a turn, for a quarter turn.
pub const COSINES: [i32; 33] = [
    16384, 16364, 16305, 16207, 16069, 15893, 15679, 15426, 15137, 14811, 14449, 14053, 13623, 13160, 12665, 12140,
    11585, 11003, 10394, 9760, 9102, 8423, 7723, 7005, 6270, 5520, 4756, 3981, 3196, 2404, 1606, 804, 0,
];
/// 16384 * 2 * sqrt(2) / 3 times the sine of 1, 2, 3 and 4 ninths of half a turn.
pub const SINES: [i32; 4] = [5283, 9929, 13377, 15212];

const fn cosine(angle: i32) -> i32 {
    let angle = (angle & 127) as usize;
    match angle {
        0..=32 => COSINES[angle],
        33..=64 => -COSINES[64 - angle],
        65..=96 => -COSINES[angle - 64],
        _ => COSINES[128 - angle],
    }
}

const fn sine(angle: i32) -> i32 {
    cosine(angle - 32)
}

/// Numbers with room for the products of a transform. Damaged data can make them wrap around.
pub trait Number: Copy + Default {
    fn add(self, other: Self) -> Self;
    fn sub(self, other: Self) -> Self;
    fn mul(self, factor: i32) -> Self;
    fn round(self, bits: u32) -> Self;
    fn get(self) -> i32;
    /// Called with every value that a decoder keeps between two steps.
    #[inline(always)]
    #[must_use]
    fn stored(self) -> Self {
        self
    }
}

macro_rules! number {
    ($type:ty) => {
        impl Number for $type {
            #[inline(always)]
            fn add(self, other: Self) -> Self {
                self.wrapping_add(other)
            }
            #[inline(always)]
            fn sub(self, other: Self) -> Self {
                self.wrapping_sub(other)
            }
            #[inline(always)]
            fn mul(self, factor: i32) -> Self {
                self.wrapping_mul(factor as Self)
            }
            #[inline(always)]
            fn round(self, bits: u32) -> Self {
                self.wrapping_add(1 << (bits - 1)) >> bits
            }
            #[inline(always)]
            fn get(self) -> i32 {
                self as i32
            }
        }
    };
}
number!(i32);

/// A number that remembers the largest size of all the numbers it was made of.
#[derive(Clone, Copy, Default)]
struct Watched {
    value: i64,
    largest: i64,
}

impl Watched {
    const fn new(value: i32) -> Self {
        let value = value as i64;
        Self {
            value,
            largest: value.abs(),
        }
    }

    fn with(self, other: Self, value: i64) -> Self {
        Self {
            value,
            largest: self.largest.max(other.largest),
        }
    }
}

impl Number for Watched {
    fn add(self, other: Self) -> Self {
        self.with(other, self.value + other.value)
    }
    fn sub(self, other: Self) -> Self {
        self.with(other, self.value - other.value)
    }
    fn mul(self, factor: i32) -> Self {
        self.with(self, self.value * i64::from(factor))
    }
    fn round(self, bits: u32) -> Self {
        self.with(self, (self.value + (1 << (bits - 1))) >> bits)
    }
    fn get(self) -> i32 {
        self.value as i32
    }
    fn stored(self) -> Self {
        Self {
            largest: self.largest.max(self.value.abs()),
            ..self
        }
    }
}

/// The same element of several rows or columns.
type Lanes<T> = [T; LANES];

#[inline(always)]
fn zip<T: Number>(a: Lanes<T>, b: Lanes<T>, operation: impl Fn(T, T) -> T) -> Lanes<T> {
    std::array::from_fn(|lane| operation(a[lane], b[lane]))
}

/// `a * x - b * y`, not rounded.
#[inline(always)]
fn difference<T: Number>(a: Lanes<T>, x: i32, b: Lanes<T>, y: i32) -> Lanes<T> {
    zip(a, b, |a, b| a.mul(x).sub(b.mul(y)))
}

/// `a * x + b * y`, not rounded.
#[inline(always)]
fn sum<T: Number>(a: Lanes<T>, x: i32, b: Lanes<T>, y: i32) -> Lanes<T> {
    zip(a, b, |a, b| a.mul(x).add(b.mul(y)))
}

#[inline(always)]
fn rounded<T: Number>(a: Lanes<T>) -> Lanes<T> {
    a.map(|value| value.round(ROUNDING_BITS).stored())
}

/// Turns the pair by an angle, function B of the specification without the exchange.
#[inline(always)]
fn rotate<T: Number, const N: usize>(t: &mut [Lanes<T>; N], a: usize, b: usize, angle: i32) {
    let (x, y) = (t[a], t[b]);
    t[a] = rounded(difference(x, cosine(angle), y, sine(angle)));
    t[b] = rounded(sum(x, sine(angle), y, cosine(angle)));
}

#[inline(always)]
fn rotate_and_swap<T: Number, const N: usize>(t: &mut [Lanes<T>; N], a: usize, b: usize, angle: i32) {
    rotate(t, a, b, angle);
    t.swap(a, b);
}

/// Sum and difference of a pair, function H.
#[inline(always)]
fn butterfly<T: Number, const N: usize>(t: &mut [Lanes<T>; N], a: usize, b: usize) {
    let (x, y) = (t[a], t[b]);
    t[a] = zip(x, y, |x, y| x.add(y).stored());
    t[b] = zip(x, y, |x, y| x.sub(y).stored());
}

#[inline(always)]
fn butterfly_flipped<T: Number, const N: usize>(t: &mut [Lanes<T>; N], a: usize, b: usize, is_flipped: bool) {
    if is_flipped {
        butterfly(t, b, a);
    } else {
        butterfly(t, a, b);
    }
}

const fn reversed(bits: u32, value: usize) -> usize {
    value.reverse_bits() >> (usize::BITS - bits)
}

/// Inverse cosine transform of the first `1 << LOG2` elements, which are in bit reversed order.
#[inline(always)]
fn cosine_steps<T: Number, const N: usize>(t: &mut [Lanes<T>; N], log2: usize) {
    let length = 1 << log2;
    let (half, quarter, eighth) = (length / 2, length / 4, length / 8);
    for index in 0..quarter {
        let first = half + index;
        rotate(t, first, length - 1 - index, 32 - reversed(5, first) as i32);
    }
    for index in 0..eighth {
        for flip in 0..2 {
            let first = half + 4 * index + 2 * flip;
            butterfly_flipped(t, first, first + 1, flip == 1);
        }
    }
    if log2 == 5 {
        for i in 0..2 {
            for j in 0..2 {
                let offset = quarter * j + 4 * i;
                rotate_and_swap(
                    t,
                    length - 2 - offset,
                    half + 1 + offset,
                    28 - 16 * i as i32 + 56 * j as i32,
                );
            }
        }
        for i in 0..2 {
            for j in 0..4 {
                let start = half + eighth * j;
                butterfly_flipped(t, start + i, start + quarter - 5 - i, j % 2 == 1);
            }
        }
    }
    if log2 >= 4 {
        for i in 0..=usize::from(log2 == 5) {
            for j in 0..2 {
                let offset = i + quarter * j;
                rotate_and_swap(
                    t,
                    length + 2 - log2 - offset,
                    half + log2 - 3 + offset,
                    24 + 48 * j as i32,
                );
            }
        }
        for i in 0..2 * log2 - 6 {
            for j in 0..2 {
                let start = half + quarter * j;
                butterfly_flipped(t, start + i, start + quarter - 1 - i, j == 1);
            }
        }
    }
    for index in 0..eighth {
        rotate_and_swap(t, length - eighth - 1 - index, half + eighth + index, 16);
    }
    for index in 0..half {
        butterfly(t, index, length - 1 - index);
    }
}

#[inline(always)]
fn inverse_cosine<T: Number, const N: usize>(t: &mut [Lanes<T>; N]) {
    let log2 = N.ilog2();
    let input = *t;
    for (index, to) in t.iter_mut().enumerate() {
        *to = input[reversed(log2, index)];
    }
    rotate_and_swap(t, 0, 1, 16);
    for log2 in 2..=log2 as usize {
        cosine_steps(t, log2);
    }
}

/// Turns two pairs of neighbours, exchanges the halves of each and adds and subtracts the pairs before rounding:
/// functions SB and SH.
#[inline(always)]
fn rotate_pairs<T: Number, const N: usize>(
    t: &mut [Lanes<T>; N],
    first: usize,
    second: usize,
    [angle, other_angle]: [i32; 2],
) {
    let turn = |x: Lanes<T>, y: Lanes<T>, angle: i32| {
        [
            sum(x, sine(angle), y, cosine(angle)),
            difference(x, cosine(angle), y, sine(angle)),
        ]
    };
    let one = turn(t[first], t[first + 1], angle);
    let other = turn(t[second], t[second + 1], other_angle);
    for half in 0..2 {
        t[first + half] = rounded(zip(one[half], other[half], T::add));
        t[second + half] = rounded(zip(one[half], other[half], T::sub));
    }
}

#[inline(always)]
fn negate<T: Number, const N: usize>(t: &mut [Lanes<T>; N], indices: &[usize]) {
    for &index in indices {
        t[index] = t[index].map(|value| T::default().sub(value));
    }
}

/// Odd elements from the start and even ones from the end take turns.
#[inline(always)]
fn sine_input<T: Number, const N: usize>(t: &mut [Lanes<T>; N]) {
    let input = *t;
    for index in 0..N / 2 {
        t[2 * index] = input[N - 1 - 2 * index];
        t[2 * index + 1] = input[2 * index];
    }
}

/// Element `index` comes from the bit reversed Gray code of `index`.
#[inline(always)]
fn sine_output<T: Number, const N: usize>(t: &mut [Lanes<T>; N]) {
    let input = *t;
    for (index, to) in t.iter_mut().enumerate() {
        *to = input[reversed(N.ilog2(), index ^ index >> 1)];
    }
}

#[inline(always)]
fn inverse_sine_4<T: Number>(t: &mut [Lanes<T>; 4]) {
    let [sine1, sine2, sine3, sine4] = SINES;
    for lane in 0..LANES {
        let [a, b, c, d] = t.map(|row| row[lane]);
        let x0 = a.mul(sine1).add(c.mul(sine4)).add(d.mul(sine2));
        let x1 = a.mul(sine2).sub(c.mul(sine1)).sub(d.mul(sine4));
        let x2 = a.sub(c).add(d).mul(sine3);
        let x3 = b.mul(sine3);
        t[0][lane] = x0.add(x3).round(ROUNDING_BITS).stored();
        t[1][lane] = x1.add(x3).round(ROUNDING_BITS).stored();
        t[2][lane] = x2.round(ROUNDING_BITS).stored();
        t[3][lane] = x0.add(x1).sub(x3).round(ROUNDING_BITS).stored();
    }
}

#[inline(always)]
fn inverse_sine_8<T: Number>(t: &mut [Lanes<T>; 8]) {
    sine_input(t);
    for index in 0..2 {
        let (a, c) = (2 * index, 4 + 2 * index);
        rotate_pairs(t, a, c, [30 - 4 * a as i32, 30 - 4 * c as i32]);
    }
    rotate_pairs(t, 4, 6, [24, -8]);
    for index in 0..2 {
        butterfly(t, index, 2 + index);
    }
    for index in 0..2 {
        rotate_and_swap(t, 2 + 4 * index, 3 + 4 * index, 16);
    }
    sine_output(t);
    negate(t, &[1, 3, 5, 7]);
}

#[inline(always)]
fn inverse_sine_16<T: Number>(t: &mut [Lanes<T>; 16]) {
    sine_input(t);
    for index in 0..4 {
        let (a, c) = (2 * index, 8 + 2 * index);
        rotate_pairs(t, a, c, [31 - 2 * a as i32, 31 - 2 * c as i32]);
    }
    for index in 0..2 {
        let (a, c) = (8 + 2 * index, 12 + 2 * index);
        rotate_pairs(t, a, c, [28 - 16 * index as i32, -4 - 16 * index as i32]);
    }
    for index in 0..4 {
        butterfly(t, index, 4 + index);
    }
    for start in [4, 12] {
        rotate_pairs(t, start, start + 2, [24, -8]);
    }
    for start in [0, 8] {
        for index in 0..2 {
            butterfly(t, start + index, start + 2 + index);
        }
    }
    for (i, j) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        let first = 2 + 4 * j + 8 * i;
        rotate(t, first, first + 1, 48 + 64 * (i ^ j) as i32);
    }
    sine_output(t);
    negate(t, &[1, 3, 13, 15]);
}

/// One dimension of a transform.
trait Step<T, const N: usize> {
    fn apply(t: &mut [Lanes<T>; N]);
}

struct Cosine;
struct Sine;

impl<T: Number, const N: usize> Step<T, N> for Cosine {
    #[inline(always)]
    fn apply(t: &mut [Lanes<T>; N]) {
        inverse_cosine(t);
    }
}
impl<T: Number> Step<T, 4> for Sine {
    #[inline(always)]
    fn apply(t: &mut [Lanes<T>; 4]) {
        inverse_sine_4(t);
    }
}
impl<T: Number> Step<T, 8> for Sine {
    #[inline(always)]
    fn apply(t: &mut [Lanes<T>; 8]) {
        inverse_sine_8(t);
    }
}
impl<T: Number> Step<T, 16> for Sine {
    #[inline(always)]
    fn apply(t: &mut [Lanes<T>; 16]) {
        inverse_sine_16(t);
    }
}

/// Where the result is added.
pub struct Output<'a, S> {
    /// From the first sample of the block on.
    pub samples: &'a mut [S],
    pub stride: usize,
}

/// The part of a transform that has coefficients other than zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Extent {
    pub rows: usize,
    pub columns: usize,
}

fn add_transform<S: Pixel, R: Step<i32, N>, C: Step<i32, N>, const N: usize>(
    values: &mut [i32],
    extent: Extent,
    output: &mut Output<'_, S>,
    shift: u32,
) {
    let mut after_rows = [[0_i32; N]; N];
    for first in (0..extent.rows).step_by(LANES) {
        let mut t = [[0_i32; LANES]; N];
        for (lane, row) in values[first * N..]
            .as_chunks_mut::<N>()
            .0
            .iter_mut()
            .take(LANES)
            .enumerate()
        {
            for (to, value) in t.iter_mut().zip(&mut row[..extent.columns]) {
                to[lane] = *value;
                *value = 0;
            }
        }
        R::apply(&mut t);
        for (lane, row) in after_rows[first..].iter_mut().take(LANES).enumerate() {
            for (to, from) in row.iter_mut().zip(&t) {
                *to = from[lane];
            }
        }
    }
    for first in (0..N).step_by(LANES) {
        let mut t = [[0_i32; LANES]; N];
        for (to, row) in t.iter_mut().zip(&after_rows[..extent.rows]) {
            to.iter_mut().zip(&row[first..]).for_each(|(to, &from)| *to = from);
        }
        C::apply(&mut t);
        for (row, residual) in output.samples.chunks_mut(output.stride).zip(&t) {
            for (sample, &value) in row[first..N].iter_mut().zip(residual) {
                let value = if shift == 0 { value } else { value.round(shift) }.get();
                *sample = S::clipped((*sample).into().wrapping_add(value));
            }
        }
    }
}

/// The same value everywhere, when only the first coefficient of a cosine transform is not zero.
fn add_constant<S: Pixel>(values: &mut [i32], side: usize, output: &mut Output<'_, S>, shift: u32) {
    let once = |value: i32| value.mul(COSINES[16]).round(ROUNDING_BITS);
    let value = once(once(values[0])).round(shift).get();
    values[0] = 0;
    for row in output.samples.chunks_mut(output.stride).take(side) {
        for sample in &mut row[..side] {
            *sample = S::clipped((*sample).into().wrapping_add(value));
        }
    }
}

/// Largest size of a number between the steps. The standard leaves the result open beyond 16 bits, and as many more as samples have beyond 8:
/// decoders with such numbers wrap around, others do not. Some of them add two numbers before they multiply the sum by the cosine of 45
/// degrees, so the result has to stay below that share of the bits. With 10 bits our own products just fit into 32 bits then.
const fn largest_number(more_bits: u32) -> i64 {
    ((1 << (15 + more_bits)) - 1) * COSINES[16] as i64 / COSINES[0] as i64
}

fn largest_inside<R: Step<Watched, N>, C: Step<Watched, N>, const N: usize>(values: &[i32]) -> i64 {
    let mut largest = 0;
    let mut half = [[Watched::default(); N]; N];
    let mut watch = |t: &[Lanes<Watched>; N]| {
        largest = t
            .as_flattened()
            .iter()
            .fold(largest, |most, number| most.max(number.largest));
    };
    for first in (0..N).step_by(LANES) {
        let mut t = [[Watched::default(); LANES]; N];
        for lane in 0..LANES.min(N) {
            for column in 0..N {
                t[column][lane] = Watched::new(values[(first + lane) * N + column]);
            }
        }
        R::apply(&mut t);
        watch(&t);
        for lane in 0..LANES.min(N) {
            for column in 0..N {
                half[first + lane][column] = Watched::new(t[column][lane].get());
            }
        }
    }
    for first in (0..N).step_by(LANES) {
        let mut t = [[Watched::default(); LANES]; N];
        for (to, row) in t.iter_mut().zip(&half) {
            to.iter_mut().zip(&row[first..]).for_each(|(to, &from)| *to = from);
        }
        C::apply(&mut t);
        watch(&t);
    }
    largest
}

/// Whether every decoder makes the same of the coefficients.
pub fn is_safe(values: &[i32], size: TransformSize, kind: TransformType, more_bits: u32) -> bool {
    let limit = largest_number(more_bits);
    // no step makes a number twice as large as the sum of the sizes of all coefficients, which is nearly always far below the limit
    let bound: i64 = values.iter().map(|&value| i64::from(value.abs())).sum();
    if 2 * bound <= limit {
        return true;
    }
    macro_rules! by_kind {
        ($side:literal) => {
            match kind {
                TransformType::Cosine => largest_inside::<Cosine, Cosine, $side>(values),
                TransformType::SineColumns => largest_inside::<Cosine, Sine, $side>(values),
                TransformType::SineRows => largest_inside::<Sine, Cosine, $side>(values),
                TransformType::Sine => largest_inside::<Sine, Sine, $side>(values),
            }
        };
    }
    let largest = match size {
        TransformSize::T4x4 => by_kind!(4),
        TransformSize::T8x8 => by_kind!(8),
        TransformSize::T16x16 => by_kind!(16),
        TransformSize::T32x32 => largest_inside::<Cosine, Cosine, 32>(values),
    };
    largest <= limit
}

/// Adds the residual to the prediction and sets the coefficients back to zero.
pub fn add_to<S: Pixel>(
    values: &mut [i32],
    size: TransformSize,
    kind: TransformType,
    extent: Extent,
    mut output: Output<'_, S>,
) {
    if extent.rows == 0 {
        return;
    }
    let shift = (4 + size as u32).min(6);
    if (extent.rows, extent.columns, kind) == (1, 1, TransformType::Cosine) {
        return add_constant(values, 4 * size.units(), &mut output, shift);
    }
    macro_rules! by_kind {
        ($side:literal) => {
            match kind {
                TransformType::Cosine => add_transform::<S, Cosine, Cosine, $side>(values, extent, &mut output, shift),
                TransformType::SineColumns => {
                    add_transform::<S, Cosine, Sine, $side>(values, extent, &mut output, shift)
                }
                TransformType::SineRows => add_transform::<S, Sine, Cosine, $side>(values, extent, &mut output, shift),
                TransformType::Sine => add_transform::<S, Sine, Sine, $side>(values, extent, &mut output, shift),
            }
        };
    }
    match size {
        TransformSize::T4x4 => by_kind!(4),
        TransformSize::T8x8 => by_kind!(8),
        TransformSize::T16x16 => by_kind!(16),
        TransformSize::T32x32 => add_transform::<S, Cosine, Cosine, 32>(values, extent, &mut output, shift),
    }
}

#[cfg(test)]
mod tests {
    use super::{TransformSize, TransformType, is_safe};

    /// Coefficients of columns that alternate between black and white: every number fits into 16 bits, yet ffmpeg wraps around.
    #[test]
    fn numbers_near_the_limit_are_not_safe() {
        let first_row = [
            16032, -12796, 3656, 7312, 0, -1828, 3656, 3656, 0, 0, 5484, 5484, 0, 3656, 14624, 16452,
        ];
        let mut values = [0; 256];
        values[..16].copy_from_slice(&first_row);
        assert!(!is_safe(&values, TransformSize::T16x16, TransformType::Cosine, 0));
        assert!(is_safe(&values, TransformSize::T16x16, TransformType::Cosine, 2));
        let smaller = values.map(|value| value * 7 / 8);
        assert!(is_safe(&smaller, TransformSize::T16x16, TransformType::Cosine, 0));
    }
}
