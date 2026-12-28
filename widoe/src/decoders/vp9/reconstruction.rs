//! Adding residuals to predictions, VP9 bitstream specification, section 8.6.2.

#![expect(
    clippy::inline_always,
    reason = "the steps only become vector instructions when they end up in one loop"
)]

use super::{
    block::TransformSize,
    picture::Sample,
    residual::{Coefficients, Extent, TransformType},
    transform::{COSINES, Cosine, LANES, Lanes, Number, ROUNDING_BITS, Sine, Step, WalshColumns, WalshRows},
};

/// With coefficients whose magnitudes add up to no more, 32 bits are enough for every step of a transform. As nothing
/// ever weighs more than about 1.4 of any of them, that leaves room for the products and the sums of two of these.
const MEDIUM_SUM: u32 = 1 << 15;

/// Where the residual is added.
pub(super) struct Output<'a, S> {
    /// From the first sample of the block on.
    pub(super) samples: &'a mut [S],
    pub(super) stride: usize,
    pub(super) max: i32,
}

/// Coefficients and the transform that turns them into a residual.
pub(super) struct Residual<'a> {
    pub(super) values: &'a mut [i32],
    pub(super) extent: Extent,
    pub(super) size: TransformSize,
    pub(super) kind: TransformType,
}

impl Residual<'_> {
    /// Whether only the first coefficient of a cosine transform is not zero.
    pub(super) fn is_constant(&self) -> bool {
        (self.extent.rows, self.extent.columns, self.kind) == (1, 1, TransformType::Cosine)
    }
}

/// Bits by which the results of a transform are too large.
pub(super) const fn shift_of(side: usize) -> u32 {
    match side {
        4 => 4,
        8 => 5,
        _ => 6,
    }
}

#[inline(always)]
fn add_transform<S: Sample, T: Number, R: Step<Lanes<T>, N>, C: Step<Lanes<T>, N>, const N: usize>(
    values: &mut [i32],
    extent: Extent,
    output: &mut Output<'_, S>,
    shift: u32,
) {
    let zero = T::default();
    let mut after_rows = [[zero; N]; N];
    for first in (0..extent.rows).step_by(LANES) {
        let mut t = [[zero; LANES]; N];
        for (to, column) in t.iter_mut().zip(values.as_chunks_mut::<N>().0).take(extent.columns) {
            for (to, value) in to.iter_mut().zip(&mut column[first..]) {
                *to = T::new(*value);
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
        let mut t = [[zero; LANES]; N];
        for (to, row) in t.iter_mut().zip(&after_rows[..extent.rows]) {
            to.iter_mut().zip(&row[first..]).for_each(|(to, &from)| *to = from);
        }
        C::apply(&mut t);
        for (row, residual) in output.samples.chunks_mut(output.stride).zip(&t) {
            for (sample, &value) in row[first..N].iter_mut().zip(residual) {
                let value = if shift == 0 { value } else { value.round(shift) }.get();
                *sample = S::clamped((*sample).into().wrapping_add(value), output.max);
            }
        }
    }
}

/// The same value everywhere, when only the first coefficient of a cosine transform is not zero.
#[inline(always)]
fn add_constant<S: Sample>(values: &mut [i32], side: usize, output: &mut Output<'_, S>) {
    let once = |value: S::Number| value.mul(COSINES[16]).round(ROUNDING_BITS);
    let value = once(once(S::Number::new(values[0]))).round(shift_of(side)).get();
    values[0] = 0;
    for row in output.samples.chunks_mut(output.stride).take(side) {
        for sample in &mut row[..side] {
            *sample = S::clamped((*sample).into().wrapping_add(value), output.max);
        }
    }
}

/// Calls a function that is generic over the steps for rows and columns and the side of a transform, which come behind
/// the types that are named here.
macro_rules! by_shape {
    ($residual:ident, $function:ident::<$($type:ty),*>$arguments:tt) => {
        by_shape!(@ $residual, $function, ($($type),*), $arguments)
    };
    (@ $residual:ident, $function:ident, $types:tt, $arguments:tt) => {
        match ($residual.size, $residual.kind) {
            (TransformSize::T4x4, TransformType::Cosine) => by_shape!(@ $function, $types, Cosine, Cosine, 4, $arguments),
            (TransformSize::T4x4, TransformType::SineColumns) => by_shape!(@ $function, $types, Cosine, Sine, 4, $arguments),
            (TransformSize::T4x4, TransformType::SineRows) => by_shape!(@ $function, $types, Sine, Cosine, 4, $arguments),
            (TransformSize::T4x4, TransformType::Sine) => by_shape!(@ $function, $types, Sine, Sine, 4, $arguments),
            (TransformSize::T8x8, TransformType::Cosine) => by_shape!(@ $function, $types, Cosine, Cosine, 8, $arguments),
            (TransformSize::T8x8, TransformType::SineColumns) => by_shape!(@ $function, $types, Cosine, Sine, 8, $arguments),
            (TransformSize::T8x8, TransformType::SineRows) => by_shape!(@ $function, $types, Sine, Cosine, 8, $arguments),
            (TransformSize::T8x8, TransformType::Sine) => by_shape!(@ $function, $types, Sine, Sine, 8, $arguments),
            (TransformSize::T16x16, TransformType::Cosine) => by_shape!(@ $function, $types, Cosine, Cosine, 16, $arguments),
            (TransformSize::T16x16, TransformType::SineColumns) => by_shape!(@ $function, $types, Cosine, Sine, 16, $arguments),
            (TransformSize::T16x16, TransformType::SineRows) => by_shape!(@ $function, $types, Sine, Cosine, 16, $arguments),
            (TransformSize::T16x16, TransformType::Sine) => by_shape!(@ $function, $types, Sine, Sine, 16, $arguments),
            (TransformSize::T32x32, _) => by_shape!(@ $function, $types, Cosine, Cosine, 32, $arguments),
        }
    };
    (@ $function:ident, ($($type:ty),*), $rows:ty, $columns:ty, $side:literal, $arguments:tt) => {
        $function::<$($type,)* $rows, $columns, $side>$arguments
    };
}
pub(super) use by_shape;

/// Adds the residual to the prediction and sets the coefficients back to zero.
#[inline(always)]
pub(super) fn add_residual<S: Sample>(residual: Residual<'_>, mut output: Output<'_, S>) {
    let is_constant = residual.is_constant();
    let Residual { values, extent, .. } = residual;
    let shift = shift_of(4 * residual.size.units());
    if is_constant {
        add_constant(values, 4 * residual.size.units(), &mut output);
    } else if extent.magnitudes <= MEDIUM_SUM {
        by_shape!(residual, add_transform::<S, i32>(values, extent, &mut output, shift));
    } else {
        by_shape!(
            residual,
            add_transform::<S, S::Number>(values, extent, &mut output, shift)
        );
    }
}

impl Coefficients {
    /// Adds the residual to the prediction and sets the coefficients back to zero.
    pub(super) fn add_to<S: Sample>(
        &mut self,
        size: TransformSize,
        kind: TransformType,
        is_lossless: bool,
        extent: Extent,
        mut output: Output<'_, S>,
    ) {
        let values = &mut self.values[..];
        if extent.rows == 0 {
            return;
        }
        if is_lossless {
            return add_transform::<S, S::Number, WalshRows, WalshColumns, 4>(values, extent, &mut output, 0);
        }
        S::add_residual(
            Residual {
                values,
                extent,
                size,
                kind,
            },
            output,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::vp9::residual::MAX_COEFFICIENTS;

    const STRIDE: usize = 40;
    const KINDS: [TransformType; 4] = [
        TransformType::Cosine,
        TransformType::SineColumns,
        TransformType::SineRows,
        TransformType::Sine,
    ];

    /// The prediction, which is the same everywhere, with this residual.
    fn added<S: Sample, T>(
        coefficients: &[(usize, i32)],
        (size, kind): (TransformSize, TransformType),
        max: i32,
        add: impl Fn(Residual<'_>, Output<'_, S>) -> T,
    ) -> Vec<i32> {
        let side = 4 * size.units();
        let mut values = vec![0; MAX_COEFFICIENTS];
        let mut extent = Extent::default();
        for &(index, value) in coefficients {
            values[index] = value;
            extent.include(index % side, index / side, value);
        }
        let mut samples = vec![S::clamped(max / 2, max); STRIDE * side];
        let residual = Residual {
            values: &mut values,
            extent,
            size,
            kind,
        };
        let output = Output {
            samples: &mut samples,
            stride: STRIDE,
            max,
        };
        add(residual, output);
        assert!(values.iter().all(|&value| value == 0));
        samples.into_iter().map(Into::into).collect()
    }

    fn compare<S: Sample>(largest: u32, max: i32, add: impl Fn(Residual<'_>, Output<'_, S>)) {
        let exact = |residual: Residual<'_>, mut output: Output<'_, S>| {
            let Residual { values, extent, .. } = residual;
            let shift = shift_of(4 * residual.size.units());
            by_shape!(residual, add_transform::<S, i64>(values, extent, &mut output, shift));
        };
        let mut state = 1_u32;
        let mut random = |end: u32| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (state >> 8) % end
        };
        for size in TransformSize::ALL {
            let count = (16 * size.units() * size.units()) as u32;
            for kind in KINDS {
                if size == TransformSize::T32x32 && kind != TransformType::Cosine {
                    continue;
                }
                let check = |coefficients: &[(usize, i32)]| {
                    let results = [
                        added(coefficients, (size, kind), max, exact),
                        added(coefficients, (size, kind), max, &add),
                    ];
                    assert!(results[0] == results[1], "{size:?} {kind:?} {coefficients:?}");
                };
                // what is largest for any step is so with all of the magnitude in one coefficient
                for index in 0..count as usize {
                    check(&[(index, largest as i32)]);
                    check(&[(index, -(largest as i32))]);
                }
                for _ in 0..300 {
                    let used = 1 + random(count.min(40));
                    let mut coefficients: Vec<(usize, i32)> = Vec::new();
                    for _ in 0..used {
                        let index = random(count) as usize;
                        let value = random(largest / used + 1) as i32;
                        if coefficients.iter().all(|&(other, _)| other != index) {
                            coefficients.push((index, if random(2) == 0 { value } else { -value }));
                        }
                    }
                    check(&coefficients);
                }
            }
        }
    }

    #[test]
    fn numbers_of_32_bits_are_enough() {
        compare::<u8>(MEDIUM_SUM, 0xff, add_residual);
        compare::<u16>(MEDIUM_SUM, 0xfff, add_residual);
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn avx2_gives_the_same() {
        use crate::decoders::vp9::transform_avx2::{self, NARROW_SUM};

        if crate::decoders::common::simd::has_avx2() {
            // SAFETY: the processor was just asked for this feature.
            compare::<u8>(NARROW_SUM, 0xff, |residual, output| unsafe {
                transform_avx2::add_residual(residual, output);
            });
            // SAFETY: the processor was just asked for this feature.
            compare::<u16>(NARROW_SUM, 0xfff, |residual, output| unsafe {
                transform_avx2::add_residual(residual, output);
            });
        }
    }
}
