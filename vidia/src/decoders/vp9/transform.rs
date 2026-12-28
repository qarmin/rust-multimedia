//! Inverse transforms, VP9 bitstream specification, section 8.7.
//!
//! Every step works on several rows or columns at once, which the compiler turns into vector instructions.

#![expect(
    clippy::inline_always,
    clippy::many_single_char_names,
    reason = "the steps only become vector instructions when they end up in one loop; the elements of a transform have no better names than those in the specification"
)]

pub(super) const ROUNDING_BITS: u32 = 14;
/// Rows or columns transformed at once.
pub(super) const LANES: usize = 8;

/// 16384 times the cosine of the index in 64ths of half a turn, for a quarter turn.
pub(super) const COSINES: [i32; 33] = [
    16384, 16364, 16305, 16207, 16069, 15893, 15679, 15426, 15137, 14811, 14449, 14053, 13623, 13160, 12665, 12140,
    11585, 11003, 10394, 9760, 9102, 8423, 7723, 7005, 6270, 5520, 4756, 3981, 3196, 2404, 1606, 804, 0,
];
/// 16384 * 2 * sqrt(2) / 3 times the sine of 1, 2, 3 and 4 ninths of half a turn.
pub(super) const SINES: [i32; 4] = [5283, 9929, 13377, 15212];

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
pub(super) trait Number: Copy + Default {
    fn new(value: i32) -> Self;
    fn add(self, other: Self) -> Self;
    fn sub(self, other: Self) -> Self;
    fn mul(self, factor: i32) -> Self;
    fn round(self, bits: u32) -> Self;
    fn get(self) -> i32;
}

macro_rules! number {
    ($type:ty) => {
        impl Number for $type {
            #[inline(always)]
            fn new(value: i32) -> Self {
                value as Self
            }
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
number!(i64);

/// The same element of several rows or columns.
pub(super) type Lanes<T> = [T; LANES];

/// Elements of several rows or columns, which are worked on at once.
pub(super) trait Vector: Copy {
    fn add(self, other: Self) -> Self;
    fn sub(self, other: Self) -> Self;
    fn negated(self) -> Self;
    /// `x * cosine - y * sine` and `x * sine + y * cosine`, rounded.
    fn rotated(x: Self, y: Self, cosine: i32, sine: i32) -> [Self; 2];
    /// Turns two pairs of neighbours, exchanges the halves of each and adds and subtracts the pairs before rounding:
    /// functions SB and SH. The angles come as cosine and sine.
    fn rotated_pairs(pairs: [[Self; 2]; 2], angles: [[i32; 2]; 2]) -> [[Self; 2]; 2];
    /// The sine transform of four elements.
    fn inverse_sine_4(t: [Self; 4]) -> [Self; 4];
}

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
    a.map(|value| value.round(ROUNDING_BITS))
}

impl<T: Number> Vector for Lanes<T> {
    #[inline(always)]
    fn add(self, other: Self) -> Self {
        zip(self, other, T::add)
    }

    #[inline(always)]
    fn sub(self, other: Self) -> Self {
        zip(self, other, T::sub)
    }

    #[inline(always)]
    fn negated(self) -> Self {
        self.map(|value| T::default().sub(value))
    }

    #[inline(always)]
    fn rotated(x: Self, y: Self, cosine: i32, sine: i32) -> [Self; 2] {
        [
            rounded(difference(x, cosine, y, sine)),
            rounded(sum(x, sine, y, cosine)),
        ]
    }

    #[inline(always)]
    fn rotated_pairs(pairs: [[Self; 2]; 2], angles: [[i32; 2]; 2]) -> [[Self; 2]; 2] {
        let turn =
            |[x, y]: [Self; 2], [cosine, sine]: [i32; 2]| [sum(x, sine, y, cosine), difference(x, cosine, y, sine)];
        let (one, other) = (turn(pairs[0], angles[0]), turn(pairs[1], angles[1]));
        [T::add, T::sub].map(|operation| [0, 1].map(|half| rounded(zip(one[half], other[half], operation))))
    }

    #[inline(always)]
    fn inverse_sine_4(mut t: [Self; 4]) -> [Self; 4] {
        let [sine1, sine2, sine3, sine4] = SINES;
        for lane in 0..LANES {
            let [a, b, c, d] = t.map(|row| row[lane]);
            let x0 = a.mul(sine1).add(c.mul(sine4)).add(d.mul(sine2));
            let x1 = a.mul(sine2).sub(c.mul(sine1)).sub(d.mul(sine4));
            let x2 = a.sub(c).add(d).mul(sine3);
            let x3 = b.mul(sine3);
            t[0][lane] = x0.add(x3).round(ROUNDING_BITS);
            t[1][lane] = x1.add(x3).round(ROUNDING_BITS);
            t[2][lane] = x2.round(ROUNDING_BITS);
            t[3][lane] = x0.add(x1).sub(x3).round(ROUNDING_BITS);
        }
        t
    }
}

/// Turns the pair by an angle, function B of the specification without the exchange.
#[inline(always)]
fn rotate<V: Vector, const N: usize>(t: &mut [V; N], a: usize, b: usize, angle: i32) {
    [t[a], t[b]] = V::rotated(t[a], t[b], cosine(angle), sine(angle));
}

#[inline(always)]
fn rotate_and_swap<V: Vector, const N: usize>(t: &mut [V; N], a: usize, b: usize, angle: i32) {
    rotate(t, a, b, angle);
    t.swap(a, b);
}

/// Sum and difference of a pair, function H.
#[inline(always)]
fn butterfly<V: Vector, const N: usize>(t: &mut [V; N], a: usize, b: usize) {
    (t[a], t[b]) = (t[a].add(t[b]), t[a].sub(t[b]));
}

#[inline(always)]
fn butterfly_flipped<V: Vector, const N: usize>(t: &mut [V; N], a: usize, b: usize, is_flipped: bool) {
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
fn cosine_steps<V: Vector, const N: usize>(t: &mut [V; N], log2: usize) {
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
fn inverse_cosine<V: Vector, const N: usize>(t: &mut [V; N]) {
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

/// Two pairs of neighbours at once, [`Vector::rotated_pairs`].
#[inline(always)]
fn rotate_pairs<V: Vector, const N: usize>(t: &mut [V; N], first: usize, second: usize, angles: [i32; 2]) {
    let pairs = [[t[first], t[first + 1]], [t[second], t[second + 1]]];
    [[t[first], t[first + 1]], [t[second], t[second + 1]]] =
        V::rotated_pairs(pairs, angles.map(|angle| [cosine(angle), sine(angle)]));
}

#[inline(always)]
fn negate<V: Vector, const N: usize>(t: &mut [V; N], indices: &[usize]) {
    for &index in indices {
        t[index] = t[index].negated();
    }
}

/// Odd elements from the start and even ones from the end take turns.
#[inline(always)]
fn sine_input<V: Vector, const N: usize>(t: &mut [V; N]) {
    let input = *t;
    for index in 0..N / 2 {
        t[2 * index] = input[N - 1 - 2 * index];
        t[2 * index + 1] = input[2 * index];
    }
}

/// Element `index` comes from the bit reversed Gray code of `index`.
#[inline(always)]
fn sine_output<V: Vector, const N: usize>(t: &mut [V; N]) {
    let input = *t;
    for (index, to) in t.iter_mut().enumerate() {
        *to = input[reversed(N.ilog2(), index ^ index >> 1)];
    }
}

#[inline(always)]
fn inverse_sine_8<V: Vector>(t: &mut [V; 8]) {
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
fn inverse_sine_16<V: Vector>(t: &mut [V; 16]) {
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

#[inline(always)]
fn inverse_walsh<T: Number>(t: &mut [Lanes<T>; 4], shift: u32) {
    for lane in 0..LANES {
        let [mut a, mut c, mut d, mut b] = t.map(|row| row[lane].get() >> shift);
        a = a.wrapping_add(c);
        d = d.wrapping_sub(b);
        let e = a.wrapping_sub(d) >> 1;
        b = e.wrapping_sub(b);
        c = e.wrapping_sub(c);
        a = a.wrapping_sub(b);
        d = d.wrapping_add(c);
        for (row, value) in t.iter_mut().zip([a, b, c, d]) {
            row[lane] = T::new(value);
        }
    }
}

/// One dimension of a transform.
pub(super) trait Step<V, const N: usize> {
    fn apply(t: &mut [V; N]);
}

pub(super) struct Cosine;
pub(super) struct Sine;
pub(super) struct WalshRows;
pub(super) struct WalshColumns;

impl<V: Vector, const N: usize> Step<V, N> for Cosine {
    #[inline(always)]
    fn apply(t: &mut [V; N]) {
        inverse_cosine(t);
    }
}
impl<V: Vector> Step<V, 4> for Sine {
    #[inline(always)]
    fn apply(t: &mut [V; 4]) {
        *t = V::inverse_sine_4(*t);
    }
}
impl<V: Vector> Step<V, 8> for Sine {
    #[inline(always)]
    fn apply(t: &mut [V; 8]) {
        inverse_sine_8(t);
    }
}
impl<V: Vector> Step<V, 16> for Sine {
    #[inline(always)]
    fn apply(t: &mut [V; 16]) {
        inverse_sine_16(t);
    }
}
impl<T: Number> Step<Lanes<T>, 4> for WalshRows {
    #[inline(always)]
    fn apply(t: &mut [Lanes<T>; 4]) {
        inverse_walsh(t, 2);
    }
}
impl<T: Number> Step<Lanes<T>, 4> for WalshColumns {
    #[inline(always)]
    fn apply(t: &mut [Lanes<T>; 4]) {
        inverse_walsh(t, 0);
    }
}
