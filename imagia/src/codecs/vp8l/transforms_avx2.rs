//! [`super::transforms`] with vectors. Where a prediction needs the pixel on the left, a step is one pixel, so what counts there is the latency from
//! one to the next.

use core::arch::x86_64::{
    __m128i, __m256i, _mm_add_epi8, _mm_add_epi16, _mm_avg_epu8, _mm_blendv_epi8, _mm_cmpgt_epi32, _mm_cvtepu8_epi16,
    _mm_cvtsi32_si128, _mm_cvtsi128_si32, _mm_loadu_si128, _mm_or_si128, _mm_packus_epi16, _mm_sad_epu8, _mm_set1_epi8,
    _mm_set1_epi32, _mm_shuffle_epi32, _mm_slli_si128, _mm_srai_epi16, _mm_srli_epi16, _mm_srli_si128,
    _mm_storeu_si128, _mm_sub_epi8, _mm_sub_epi16, _mm_xor_si128, _mm256_add_epi8, _mm256_and_si256,
    _mm256_andnot_si256, _mm256_castsi256_si128, _mm256_extracti128_si256, _mm256_loadu_si256, _mm256_mulhi_epi16,
    _mm256_or_si256, _mm256_set1_epi32, _mm256_setr_epi8, _mm256_shuffle_epi8, _mm256_shufflehi_epi16,
    _mm256_shufflelo_epi16, _mm256_slli_epi16, _mm256_srli_epi32, _mm256_storeu_si256,
};

use super::transforms::{
    Factors, Mode, OPAQUE, add_cross_color_portable, add_green_portable, predict_run, runs, store_rgb_portable,
    store_rgba_portable,
};

const LANES: usize = 8;
const HALF_LANES: usize = LANES / 2;

#[inline]
#[target_feature(enable = "avx2")]
fn load8(pixels: &[u32; LANES]) -> __m256i {
    // SAFETY: the array has the size of the vector.
    unsafe { _mm256_loadu_si256(pixels.as_ptr().cast()) }
}

#[inline]
#[target_feature(enable = "avx2")]
fn store8(pixels: &mut [u32; LANES], value: __m256i) {
    // SAFETY: the array has the size of the vector.
    unsafe { _mm256_storeu_si256(pixels.as_mut_ptr().cast(), value) }
}

#[inline]
#[target_feature(enable = "avx2")]
fn load4(pixels: &[u32; HALF_LANES]) -> __m128i {
    // SAFETY: the array has the size of the vector.
    unsafe { _mm_loadu_si128(pixels.as_ptr().cast()) }
}

#[inline]
#[target_feature(enable = "avx2")]
fn store4(pixels: &mut [u32; HALF_LANES], value: __m128i) {
    // SAFETY: the array has the size of the vector.
    unsafe { _mm_storeu_si128(pixels.as_mut_ptr().cast(), value) }
}

#[target_feature(enable = "avx2")]
pub(super) fn add_green(row: &mut [u32]) {
    // -1 gives a zero
    let places = _mm256_setr_epi8(
        1, -1, 1, -1, 5, -1, 5, -1, 9, -1, 9, -1, 13, -1, 13, -1, 1, -1, 1, -1, 5, -1, 5, -1, 9, -1, 9, -1, 13, -1, 13,
        -1,
    );
    let (whole, rest) = row.as_chunks_mut();
    for pixels in whole {
        let value = load8(pixels);
        store8(pixels, _mm256_add_epi8(value, _mm256_shuffle_epi8(value, places)));
    }
    add_green_portable(rest);
}

#[target_feature(enable = "avx2")]
pub(super) fn add_cross_color(row: &mut [u32], tiles: &[u32], bits: u32) {
    let alpha_green = _mm256_set1_epi32(0xFF00_FF00_u32 as i32);
    for (pixels, &tile) in row.chunks_mut(1 << bits).zip(tiles) {
        let factors = Factors::of(tile);
        // the high half of the product with a colour in the upper byte is the product of both divided by 32
        let factor = |factor: i8| i32::from(factor) << 3;
        let of_green = _mm256_set1_epi32(factor(factors.green_to_red) << 16 | factor(factors.green_to_blue) & 0xFFFF);
        let of_red = _mm256_set1_epi32(factor(factors.red_to_blue) << 16);
        let (whole, rest) = pixels.as_chunks_mut();
        for pixels in whole {
            let value = load8(pixels);
            let kept = _mm256_and_si256(value, alpha_green);
            let green = _mm256_shufflehi_epi16::<0b10_10_00_00>(_mm256_shufflelo_epi16::<0b10_10_00_00>(kept));
            let with_green = _mm256_add_epi8(value, _mm256_mulhi_epi16(green, of_green));
            let red = _mm256_slli_epi16::<8>(with_green);
            let to_blue = _mm256_srli_epi32::<16>(_mm256_mulhi_epi16(red, of_red));
            let sum = _mm256_add_epi8(with_green, to_blue);
            store8(pixels, _mm256_or_si256(_mm256_andnot_si256(alpha_green, sum), kept));
        }
        add_cross_color_portable(rest, factors);
    }
}

#[target_feature(enable = "avx2")]
pub(super) fn predict_tiles(row: &mut [u32], above: &[u32], tiles: &[u32], bits: u32) {
    for (mode, from, to) in runs(tiles, bits, row.len()) {
        predict(mode, row, above, from, to);
    }
}

/// The neighbours above left, above and above right of four pixels.
#[inline]
#[target_feature(enable = "avx2")]
fn neighbours_of_four(above: &[u32; HALF_LANES + 2]) -> [__m128i; 3] {
    let [a, b, c, d, e, f] = *above;
    [load4(&[a, b, c, d]), load4(&[b, c, d, e]), load4(&[c, d, e, f])]
}

/// The average rounded down; that of the processor is rounded up.
#[inline]
#[target_feature(enable = "avx2")]
fn average(a: __m128i, b: __m128i) -> __m128i {
    not(_mm_avg_epu8(not(a), not(b)))
}

#[inline]
#[target_feature(enable = "avx2")]
fn not(a: __m128i) -> __m128i {
    _mm_xor_si128(a, _mm_set1_epi8(-1))
}

/// [`predict_run`] for a run that is not empty.
#[target_feature(enable = "avx2")]
fn predict(mode: Mode, row: &mut [u32], above: &[u32], from: usize, to: usize) {
    /// Four pixels at once, each from those above.
    macro_rules! from_above {
        (|$tl:ident, $t:ident, $tr:ident| $prediction:expr) => {{
            let whole = row[from..to].as_chunks_mut::<HALF_LANES>().0;
            let done = whole.len() * HALF_LANES;
            for (pixels, neighbours) in whole
                .iter_mut()
                .zip(above[from - 1..].windows(HALF_LANES + 2).step_by(HALF_LANES))
            {
                let Some(neighbours) = neighbours.first_chunk() else {
                    break;
                };
                let [$tl, $t, $tr] = neighbours_of_four(neighbours);
                store4(pixels, _mm_add_epi8(load4(pixels), $prediction));
            }
            predict_run(mode, row, above, from + done, to);
        }};
    }
    /// One pixel after the other. `$state` is what is kept of a pixel for the next one: `$keep` makes it of a pixel, `$next` of the state
    /// before with the coded pixel and its neighbours, and `$result` turns it into a pixel.
    macro_rules! with_left {
        (|$state:ident, $pixel:ident, $tl:ident, $t:ident, $tr:ident| $next:expr, $keep:expr, $result:expr) => {{
            let mut $state = {
                let $pixel = _mm_cvtsi32_si128(row[from - 1] as i32);
                $keep
            };
            for (out, neighbours) in row[from..to].iter_mut().zip(above[from - 1..].windows(3)) {
                let $pixel = _mm_cvtsi32_si128(*out as i32);
                let $tl = _mm_cvtsi32_si128(neighbours[0] as i32);
                let $t = _mm_cvtsi32_si128(neighbours[1] as i32);
                let $tr = _mm_cvtsi32_si128(neighbours[2] as i32);
                $state = $next;
                *out = _mm_cvtsi128_si32($result) as u32;
            }
        }};
    }
    /// For averages with the left pixel. The state is the inverted pixel: with both sides inverted the average of the processor is rounded the
    /// right way, and the inverse of the average plus the coded pixel is the difference of the two.
    macro_rules! average_with_left {
        (|$left:ident, $tl:ident, $t:ident, $tr:ident| $average:expr) => {
            with_left!(
                |$left, pixel, $tl, $t, $tr| _mm_sub_epi8($average, pixel),
                not(pixel),
                not($left)
            )
        };
    }
    match mode {
        Mode::Opaque => from_above!(|_tl, _t, _tr| _mm_set1_epi32(OPAQUE as i32)),
        Mode::Above => from_above!(|_tl, t, _tr| t),
        Mode::AboveRight => from_above!(|_tl, _t, tr| tr),
        Mode::AboveLeft => from_above!(|tl, _t, _tr| tl),
        Mode::AboveLeftAbove => from_above!(|tl, t, _tr| average(tl, t)),
        Mode::AboveAboveRight => from_above!(|_tl, t, tr| average(t, tr)),
        Mode::Left => sum_up(row, from, to),
        Mode::LeftAboveRightAbove => {
            average_with_left!(|left, _tl, t, tr| _mm_avg_epu8(_mm_avg_epu8(left, not(tr)), not(t)));
        }
        Mode::LeftAboveLeft => average_with_left!(|left, tl, _t, _tr| _mm_avg_epu8(left, not(tl))),
        Mode::LeftAbove => average_with_left!(|left, _tl, t, _tr| _mm_avg_epu8(left, not(t))),
        Mode::AllFour => average_with_left!(|left, tl, t, tr| {
            _mm_avg_epu8(_mm_avg_epu8(left, not(tl)), _mm_avg_epu8(not(t), not(tr)))
        }),
        Mode::Select => with_left!(
            |left, pixel, tl, t, _tr| {
                let takes_left = _mm_cmpgt_epi32(_mm_sad_epu8(left, tl), _mm_sad_epu8(t, tl));
                _mm_add_epi8(_mm_blendv_epi8(t, left, takes_left), pixel)
            },
            pixel,
            left
        ),
        Mode::Gradient => with_left!(
            |left, pixel, tl, t, _tr| {
                let step = _mm_sub_epi16(_mm_cvtepu8_epi16(t), _mm_cvtepu8_epi16(tl));
                let prediction = _mm_add_epi16(left, step);
                _mm_cvtepu8_epi16(_mm_add_epi8(_mm_packus_epi16(prediction, prediction), pixel))
            },
            _mm_cvtepu8_epi16(pixel),
            _mm_packus_epi16(left, left)
        ),
        Mode::HalfGradient => with_left!(
            |left, pixel, tl, t, _tr| {
                let average = _mm_srli_epi16::<1>(_mm_add_epi16(left, _mm_cvtepu8_epi16(t)));
                let step = _mm_sub_epi16(average, _mm_cvtepu8_epi16(tl));
                let half = _mm_srai_epi16::<1>(_mm_add_epi16(step, _mm_srli_epi16::<15>(step)));
                let prediction = _mm_add_epi16(average, half);
                _mm_cvtepu8_epi16(_mm_add_epi8(_mm_packus_epi16(prediction, prediction), pixel))
            },
            _mm_cvtepu8_epi16(pixel),
            _mm_packus_epi16(left, left)
        ),
    }
}

/// Adds to each pixel the one on the left.
#[target_feature(enable = "avx2")]
fn sum_up(row: &mut [u32], from: usize, to: usize) {
    let mut last = _mm_set1_epi32(row[from - 1] as i32);
    let (whole, rest) = row[from..to].as_chunks_mut();
    for pixels in whole {
        let value = load4(pixels);
        let pairs = _mm_add_epi8(value, _mm_slli_si128::<4>(value));
        let sums = _mm_add_epi8(_mm_add_epi8(pairs, _mm_slli_si128::<8>(pairs)), last);
        store4(pixels, sums);
        last = _mm_shuffle_epi32::<0b11_11_11_11>(sums);
    }
    for pixel in rest {
        last = _mm_add_epi8(last, _mm_cvtsi32_si128(*pixel as i32));
        *pixel = _mm_cvtsi128_si32(last) as u32;
    }
}

#[target_feature(enable = "avx2")]
pub(super) fn store_rgb(out: &mut [[u8; 3]], row: &[u32]) {
    const STEP: usize = 16;
    let order = _mm256_setr_epi8(
        2, 1, 0, 6, 5, 4, 10, 9, 8, 14, 13, 12, -1, -1, -1, -1, 2, 1, 0, 6, 5, 4, 10, 9, 8, 14, 13, 12, -1, -1, -1, -1,
    );
    let (whole, rest) = row.as_chunks::<STEP>();
    let (out, out_rest) = out.split_at_mut(whole.len() * STEP);
    for (out, pixels) in out.as_chunks_mut::<STEP>().0.iter_mut().zip(whole) {
        let (halves, _) = pixels.as_chunks();
        let (a, b) = (
            _mm256_shuffle_epi8(load8(&halves[0]), order),
            _mm256_shuffle_epi8(load8(&halves[1]), order),
        );
        let (a, c) = (_mm256_castsi256_si128(a), _mm256_extracti128_si256::<1>(a));
        let (e, g) = (_mm256_castsi256_si128(b), _mm256_extracti128_si256::<1>(b));
        // twelve bytes each, put together to three vectors
        let bytes = [
            _mm_or_si128(a, _mm_slli_si128::<12>(c)),
            _mm_or_si128(_mm_srli_si128::<4>(c), _mm_slli_si128::<8>(e)),
            _mm_or_si128(_mm_srli_si128::<8>(e), _mm_slli_si128::<4>(g)),
        ];
        for (out, bytes) in out.as_flattened_mut().as_chunks_mut::<16>().0.iter_mut().zip(bytes) {
            // SAFETY: the array has the size of the vector.
            unsafe { _mm_storeu_si128(out.as_mut_ptr().cast(), bytes) };
        }
    }
    store_rgb_portable(out_rest, rest);
}

#[target_feature(enable = "avx2")]
pub(super) fn store_rgba(out: &mut [[u8; 4]], row: &[u32], mask: u32) {
    let order = _mm256_setr_epi8(
        2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15, 2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15,
    );
    let mask_lanes = _mm256_set1_epi32(mask as i32);
    let (whole, rest) = row.as_chunks::<LANES>();
    let (out, out_rest) = out.split_at_mut(whole.len() * LANES);
    for (out, pixels) in out.as_chunks_mut::<LANES>().0.iter_mut().zip(whole) {
        let value = _mm256_shuffle_epi8(_mm256_or_si256(load8(pixels), mask_lanes), order);
        // SAFETY: eight pixels of four bytes are the size of the vector.
        unsafe { _mm256_storeu_si256(out.as_mut_ptr().cast(), value) };
    }
    store_rgba_portable(out_rest, rest, mask);
}
