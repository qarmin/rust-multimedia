//! AVX2 version of the inverse transforms with the coefficients of eight columns or rows in one vector, equivalent to `rav1d::itx::inv_txfm_add`: both run the same code of `rav1d::itx_1d`.

use core::{
    arch::x86_64::{
        __m256i, _mm_cvtsi32_si128, _mm256_add_epi32, _mm256_loadu_si256, _mm256_max_epi32, _mm256_min_epi32,
        _mm256_mullo_epi32, _mm256_or_si256, _mm256_permute2x128_si256, _mm256_set1_epi32, _mm256_setzero_si256,
        _mm256_sra_epi32, _mm256_storeu_si256, _mm256_sub_epi32, _mm256_testz_si256, _mm256_unpackhi_epi32,
        _mm256_unpackhi_epi64, _mm256_unpacklo_epi32, _mm256_unpacklo_epi64,
    },
    num::NonZeroUsize,
    ops::{Add, Mul, Neg, Shr, Sub},
};

use crate::decoders::av1::rav1d::{
    include::{
        common::bitdepth::{AsPrimitive, BitDepth},
        dav1d::picture::Rav1dPictureDataComponentOffset,
    },
    itx::{Shape, Transform},
    itx_1d::{
        Lane, rav1d_inv_adst4_1d_c, rav1d_inv_adst8_1d_c, rav1d_inv_adst16_1d_c, rav1d_inv_dct4_1d_c,
        rav1d_inv_dct8_1d_c, rav1d_inv_dct16_1d_c, rav1d_inv_dct32_1d_c, rav1d_inv_dct64_1d_c,
        rav1d_inv_flipadst4_1d_c, rav1d_inv_flipadst8_1d_c, rav1d_inv_flipadst16_1d_c, rav1d_inv_identity4_1d_c,
        rav1d_inv_identity8_1d_c, rav1d_inv_identity16_1d_c, rav1d_inv_identity32_1d_c,
    },
    strided::Strided as _,
};

const LANES: usize = 8;
/// Coefficients behind this row and column are zero and not coded.
const MAX_CODED: usize = 32;

/// Eight numbers. Only functions with AVX2 make one, so whoever has one runs on a CPU that supports it.
#[derive(Clone, Copy)]
struct I32x8(__m256i);

impl I32x8 {
    #[inline]
    #[target_feature(enable = "avx2")]
    fn splat(value: i32) -> Self {
        Self(_mm256_set1_epi32(value))
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    fn load(values: [i32; LANES]) -> Self {
        // SAFETY: `values` holds exactly 32 readable bytes.
        Self(unsafe { _mm256_loadu_si256(values.as_ptr().cast()) })
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    fn store(self) -> [i32; LANES] {
        let mut values = [0; LANES];
        // SAFETY: `values` holds exactly 32 writable bytes.
        unsafe { _mm256_storeu_si256(values.as_mut_ptr().cast(), self.0) };
        values
    }
}

macro_rules! operator {
    ($trait:ident, $function:ident, $right:ty, |$a:ident, $b:ident| $result:expr) => {
        impl $trait<$right> for I32x8 {
            type Output = Self;

            #[inline(always)]
            fn $function(self, right: $right) -> Self {
                let ($a, $b) = (self.0, right);
                // SAFETY: a value of this type exists only where AVX2 is supported.
                Self(unsafe { $result })
            }
        }
    };
}

operator!(Add, add, Self, |a, b| _mm256_add_epi32(a, b.0));
operator!(Sub, sub, Self, |a, b| _mm256_sub_epi32(a, b.0));
operator!(Add, add, i32, |a, b| _mm256_add_epi32(a, _mm256_set1_epi32(b)));
operator!(Mul, mul, i32, |a, b| _mm256_mullo_epi32(a, _mm256_set1_epi32(b)));
operator!(Shr, shr, i32, |a, b| _mm256_sra_epi32(a, _mm_cvtsi32_si128(b)));

impl Neg for I32x8 {
    type Output = Self;

    #[inline(always)]
    fn neg(self) -> Self {
        // SAFETY: a value of this type exists only where AVX2 is supported.
        Self(unsafe { _mm256_sub_epi32(_mm256_setzero_si256(), self.0) })
    }
}

impl Lane for I32x8 {
    #[inline(always)]
    fn clip(self, min: i32, max: i32) -> Self {
        // SAFETY: a value of this type exists only where AVX2 is supported.
        Self(unsafe { _mm256_min_epi32(_mm256_max_epi32(self.0, _mm256_set1_epi32(min)), _mm256_set1_epi32(max)) })
    }
}

macro_rules! transforms {
    ($($name:ident = $original:ident;)*) => {
        $(
            #[target_feature(enable = "avx2")]
            fn $name(c: &mut [I32x8], min: i32, max: i32) {
                $original(c, NonZeroUsize::MIN, min, max);
            }
        )*
    };
}

transforms! {
    identity4 = rav1d_inv_identity4_1d_c;
    identity8 = rav1d_inv_identity8_1d_c;
    identity16 = rav1d_inv_identity16_1d_c;
    identity32 = rav1d_inv_identity32_1d_c;
    dct4 = rav1d_inv_dct4_1d_c;
    dct8 = rav1d_inv_dct8_1d_c;
    dct16 = rav1d_inv_dct16_1d_c;
    dct32 = rav1d_inv_dct32_1d_c;
    dct64 = rav1d_inv_dct64_1d_c;
    adst4 = rav1d_inv_adst4_1d_c;
    adst8 = rav1d_inv_adst8_1d_c;
    adst16 = rav1d_inv_adst16_1d_c;
    flip_adst4 = rav1d_inv_flipadst4_1d_c;
    flip_adst8 = rav1d_inv_flipadst8_1d_c;
    flip_adst16 = rav1d_inv_flipadst16_1d_c;
}

#[inline]
#[target_feature(enable = "avx2")]
fn transform(kind: Transform, c: &mut [I32x8], min: i32, max: i32) {
    match (kind, c.len()) {
        (Transform::Identity, 4) => identity4(c, min, max),
        (Transform::Identity, 8) => identity8(c, min, max),
        (Transform::Identity, 16) => identity16(c, min, max),
        (Transform::Identity, 32) => identity32(c, min, max),
        (Transform::Dct, 4) => dct4(c, min, max),
        (Transform::Dct, 8) => dct8(c, min, max),
        (Transform::Dct, 16) => dct16(c, min, max),
        (Transform::Dct, 32) => dct32(c, min, max),
        (Transform::Dct, 64) => dct64(c, min, max),
        (Transform::Adst, 4) => adst4(c, min, max),
        (Transform::Adst, 8) => adst8(c, min, max),
        (Transform::Adst, 16) => adst16(c, min, max),
        (Transform::FlipAdst, 4) => flip_adst4(c, min, max),
        (Transform::FlipAdst, 8) => flip_adst8(c, min, max),
        (Transform::FlipAdst, 16) => flip_adst16(c, min, max),
        _ => unreachable!("AV1 has no such transform"),
    }
}

#[inline]
#[target_feature(enable = "avx2")]
fn transpose(rows: [I32x8; LANES]) -> [I32x8; LANES] {
    let rows = rows.map(|row| row.0);
    // four rows as pairs of columns, for the lower and the upper half of each vector
    let quarter = |first: usize| {
        let (low, high) = (
            _mm256_unpacklo_epi32(rows[first], rows[first + 1]),
            _mm256_unpackhi_epi32(rows[first], rows[first + 1]),
        );
        let (low_2, high_2) = (
            _mm256_unpacklo_epi32(rows[first + 2], rows[first + 3]),
            _mm256_unpackhi_epi32(rows[first + 2], rows[first + 3]),
        );
        [
            _mm256_unpacklo_epi64(low, low_2),
            _mm256_unpackhi_epi64(low, low_2),
            _mm256_unpacklo_epi64(high, high_2),
            _mm256_unpackhi_epi64(high, high_2),
        ]
    };
    let (left, right) = (quarter(0), quarter(4));
    core::array::from_fn(|column| {
        let (left, right) = (left[column % 4], right[column % 4]);
        I32x8(if column < 4 {
            _mm256_permute2x128_si256::<0x20>(left, right)
        } else {
            _mm256_permute2x128_si256::<0x31>(left, right)
        })
    })
}

/// Transforms the coefficients, sets them to zero and adds the result to the picture.
#[target_feature(enable = "avx2")]
pub(crate) fn add<BD: BitDepth, const W: usize, const H: usize>(
    dst: Rav1dPictureDataComponentOffset,
    coeff: &mut [BD::Coef],
    shape: &Shape,
    bd: BD,
) {
    match W.max(LANES) * H {
        0..=128 => add_with::<BD, W, H, 16>(dst, coeff, shape, bd),
        129..=256 => add_with::<BD, W, H, 32>(dst, coeff, shape, bd),
        257..=512 => add_with::<BD, W, H, 64>(dst, coeff, shape, bd),
        513..=1024 => add_with::<BD, W, H, 128>(dst, coeff, shape, bd),
        _ => add_with::<BD, W, H, 512>(dst, coeff, shape, bd),
    }
}

/// `SPACE` is the least number of vectors that hold the block.
#[inline]
#[target_feature(enable = "avx2")]
fn add_with<BD: BitDepth, const W: usize, const H: usize, const SPACE: usize>(
    dst: Rav1dPictureDataComponentOffset,
    coeff: &mut [BD::Coef],
    shape: &Shape,
    bd: BD,
) {
    let coded_height = H.min(MAX_CODED);
    let coded_width = W.min(MAX_CODED);
    let coeff = &mut coeff[..coded_height * coded_width];
    let is_half = W * 2 == H || H * 2 == W;
    let zero = I32x8::splat(0);
    // columns of eight samples, one after another
    let mut block = [zero; SPACE];
    let block = &mut block[..W.div_ceil(LANES) * H];
    let round = (1 << shape.shift) >> 1;

    for y in (0..coded_height).step_by(LANES) {
        let count = LANES.min(coded_height - y);
        let mut rows = [zero; W];
        let mut any = zero.0;
        for (row, column) in rows.iter_mut().zip(coeff.chunks_exact(coded_height)) {
            let mut values = [0; LANES];
            for (value, coefficient) in values[..count].iter_mut().zip(&column[y..y + count]) {
                *value = (*coefficient).as_::<i32>();
            }
            let values = I32x8::load(values);
            any = _mm256_or_si256(any, values.0);
            *row = if is_half { (values * 181 + 128) >> 8 } else { values };
        }
        // rows of zeros stay zeros
        if _mm256_testz_si256(any, any) != 0 {
            continue;
        }
        transform(shape.first, &mut rows, shape.row_min, !shape.row_min);
        for (columns, block) in rows.chunks(LANES).zip(block.as_chunks_mut::<H>().0) {
            let mut square = [zero; LANES];
            for (to, &from) in square.iter_mut().zip(columns) {
                *to = ((from + round) >> i32::from(shape.shift)).clip(shape.column_min, !shape.column_min);
            }
            block[y..y + count].copy_from_slice(&transpose(square)[..count]);
        }
    }
    coeff.fill(0.into());

    let largest = bd.bitdepth_max().as_::<i32>();
    let count = W.min(LANES);
    for (index, column) in block.as_chunks_mut::<H>().0.iter_mut().enumerate() {
        transform(shape.second, column, shape.column_min, !shape.column_min);
        for (y, &row) in column.iter().enumerate() {
            let dst = dst + (y as isize * dst.pixel_stride::<BD>() + (index * LANES) as isize);
            let dst = &mut *dst.slice_mut::<BD>(count);
            let mut samples = [0; LANES];
            for (sample, pixel) in samples.iter_mut().zip(&*dst) {
                *sample = (*pixel).as_::<i32>();
            }
            let samples = (I32x8::load(samples) + ((row + 8) >> 4)).clip(0, largest).store();
            for (pixel, sample) in dst.iter_mut().zip(samples) {
                *pixel = sample.as_::<BD::Pixel>();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: i32 = 1 << 15;

    #[test]
    fn eight_lanes_equal_eight_single_transforms() {
        type Single = fn(&mut [i32], NonZeroUsize, i32, i32);
        let all: [(Transform, usize, Single); 15] = [
            (Transform::Identity, 4, rav1d_inv_identity4_1d_c),
            (Transform::Identity, 8, rav1d_inv_identity8_1d_c),
            (Transform::Identity, 16, rav1d_inv_identity16_1d_c),
            (Transform::Identity, 32, rav1d_inv_identity32_1d_c),
            (Transform::Dct, 4, rav1d_inv_dct4_1d_c),
            (Transform::Dct, 8, rav1d_inv_dct8_1d_c),
            (Transform::Dct, 16, rav1d_inv_dct16_1d_c),
            (Transform::Dct, 32, rav1d_inv_dct32_1d_c),
            (Transform::Dct, 64, rav1d_inv_dct64_1d_c),
            (Transform::Adst, 4, rav1d_inv_adst4_1d_c),
            (Transform::Adst, 8, rav1d_inv_adst8_1d_c),
            (Transform::Adst, 16, rav1d_inv_adst16_1d_c),
            (Transform::FlipAdst, 4, rav1d_inv_flipadst4_1d_c),
            (Transform::FlipAdst, 8, rav1d_inv_flipadst8_1d_c),
            (Transform::FlipAdst, 16, rav1d_inv_flipadst16_1d_c),
        ];
        if !is_x86_feature_detected!("avx2") {
            return;
        }
        let mut state = 1_u32;
        for round in 0..200 {
            for (kind, size, single) in all {
                let columns: [[i32; 64]; LANES] = core::array::from_fn(|_| {
                    core::array::from_fn(|row| {
                        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        let value = (state >> 8) as i32 % LIMIT;
                        // sparse blocks as well as extreme ones
                        match round % 3 {
                            0 if row > 3 => 0,
                            1 => value.signum() * (LIMIT - 1),
                            _ => value,
                        }
                    })
                });
                // SAFETY: AVX2 support was checked above.
                let lanes = unsafe { transform_columns(kind, size, &columns) };
                for (lane, mut column) in columns.into_iter().enumerate() {
                    single(&mut column[..size], NonZeroUsize::MIN, -LIMIT, LIMIT - 1);
                    for (row, &expected) in column[..size].iter().enumerate() {
                        assert_eq!(
                            lanes[row][lane], expected,
                            "transform of {size}, row {row}, lane {lane}"
                        );
                    }
                }
            }
        }
    }

    #[target_feature(enable = "avx2")]
    fn transform_columns(kind: Transform, size: usize, columns: &[[i32; 64]; LANES]) -> [[i32; LANES]; 64] {
        let mut rows: [_; 64] = core::array::from_fn(|row| I32x8::load(columns.map(|column| column[row])));
        transform(kind, &mut rows[..size], -LIMIT, LIMIT - 1);
        rows.map(|row| row.store())
    }
}
