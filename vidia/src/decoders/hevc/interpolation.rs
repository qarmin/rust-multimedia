//! Samples between those of a reference, ITU-T H.265 clauses 8.5.3.3.3.2 and 8.5.3.3.3.3.

#[cfg(target_arch = "x86_64")]
mod avx2;

use crate::decoders::hevc::{
    format::{Level, Sample},
    scratch::LARGEST_BLOCK,
};

/// Formulas 8-224 to 8-226, by quarters of a sample.
const LUMA: [[i16; 8]; 4] = [
    [0, 0, 0, 64, 0, 0, 0, 0],
    [-1, 4, -10, 58, 17, -5, 1, 0],
    [-1, 4, -11, 40, 40, -11, 4, -1],
    [0, 1, -5, 17, 58, -10, 4, -1],
];
/// Formulas 8-241 to 8-254, by eighths of a sample.
const CHROMA: [[i16; 4]; 8] = [
    [0, 64, 0, 0],
    [-2, 58, 10, -2],
    [-4, 54, 16, -2],
    [-6, 46, 28, -4],
    [-4, 36, 36, -4],
    [-4, 28, 46, -6],
    [-2, 16, 54, -4],
    [-2, 10, 58, -2],
];

/// Samples in front of a position that the filters need, for luma and chroma. One more is needed behind it.
pub const BEFORE_LUMA: usize = 3;
pub const BEFORE_CHROMA: usize = 1;

/// Samples of a reference with room for the filters around the block.
#[derive(Clone, Copy)]
pub struct Source<'a, S> {
    pub samples: &'a [S],
    /// Of the first sample of the block without its fraction.
    pub start: usize,
    pub stride: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct Fraction {
    pub x: usize,
    pub y: usize,
}

impl Fraction {
    pub const fn is_none(self) -> bool {
        self.x == 0 && self.y == 0
    }
}

#[derive(Clone, Copy, Debug)]
pub struct BlockSize {
    pub width: usize,
    pub height: usize,
}

/// Rows of the results are this far apart.
pub const PREDICTION_STRIDE: usize = LARGEST_BLOCK;

/// `shift1` and `shift3`
#[derive(Clone, Copy)]
struct Shifts {
    first: u32,
    whole: u32,
}

const SECOND_SHIFT: u32 = 6;
/// Taken from all predictions, because the highest ones need more than the 16 bits they are kept in otherwise.
pub const PREDICTION_OFFSET: i32 = 1 << 13;

impl Shifts {
    fn new(depth: u32) -> Self {
        Self {
            first: (depth - 8).min(4),
            whole: 14_u32.saturating_sub(depth).max(2),
        }
    }
}

/// Writes a prediction with more precision than the samples have, less [`PREDICTION_OFFSET`]. `rows` is room for the
/// horizontal pass. Behind the columns of the block anything may be written up to the next multiple of 16.
pub fn interpolate_luma<S: Sample, L: Level>(
    source: Source<'_, S>,
    size: BlockSize,
    fraction: Fraction,
    depth: u32,
    rows: &mut [L],
    target: &mut [L],
) {
    let taps = (&LUMA[fraction.x], &LUMA[fraction.y]);
    interpolate::<S, L, 8, BEFORE_LUMA>(source, size, fraction, taps, depth, (rows, target));
}

pub fn interpolate_chroma<S: Sample, L: Level>(
    source: Source<'_, S>,
    size: BlockSize,
    fraction: Fraction,
    depth: u32,
    rows: &mut [L],
    target: &mut [L],
) {
    let taps = (&CHROMA[fraction.x], &CHROMA[fraction.y]);
    interpolate::<S, L, 4, BEFORE_CHROMA>(source, size, fraction, taps, depth, (rows, target));
}

type Taps<'a, const TAPS: usize> = (&'a [i16; TAPS], &'a [i16; TAPS]);

fn interpolate<S: Sample, L: Level, const TAPS: usize, const BEFORE: usize>(
    source: Source<'_, S>,
    size: BlockSize,
    fraction: Fraction,
    (taps_x, taps_y): Taps<'_, TAPS>,
    depth: u32,
    (rows, target): (&mut [L], &mut [L]),
) {
    let shifts = Shifts::new(depth);
    let Source { samples, start, stride } = source;
    let direct = |step: usize| Pass {
        stride,
        step,
        size,
        shift: shifts.first,
        offset: PREDICTION_OFFSET,
    };
    match (fraction.x > 0, fraction.y > 0) {
        (false, false) => widen(&samples[start..], stride, size, shifts.whole, target),
        (true, false) => filter(&samples[start - BEFORE..], taps_x, direct(1), target),
        (false, true) => filter(&samples[start - BEFORE * stride..], taps_y, direct(stride), target),
        (true, true) => {
            let across = Pass {
                size: BlockSize {
                    width: size.width,
                    height: size.height + TAPS - 1,
                },
                offset: 0,
                ..direct(1)
            };
            filter(&samples[start - BEFORE * stride - BEFORE..], taps_x, across, rows);
            filter_again(rows, size, taps_y, target);
        }
    }
}

/// The prediction of a vector without a fraction.
fn widen<S: Sample, L: Level>(samples: &[S], stride: usize, size: BlockSize, shift: u32, target: &mut [L]) {
    #[cfg(target_arch = "x86_64")]
    if crate::decoders::common::simd::has_avx2() {
        // SAFETY: the processor was just asked for these features.
        return unsafe { avx2::widen(samples, stride, size, shift, target) };
    }
    widen_rows(samples, stride, size, shift, target);
}

#[inline(always)]
fn widen_rows<S: Sample, L: Level>(samples: &[S], stride: usize, size: BlockSize, shift: u32, target: &mut [L]) {
    let rows = samples.chunks(stride).zip(target.chunks_mut(PREDICTION_STRIDE));
    for (from, to) in rows.take(size.height) {
        for (to, from) in to[..size.width].iter_mut().zip(from) {
            *to = L::new((from.get() << shift) - PREDICTION_OFFSET);
        }
    }
}

/// One direction of an interpolation.
#[derive(Clone, Copy, Debug)]
pub struct Pass {
    /// Between the rows of the input.
    pub stride: usize,
    /// Between the values that are weighed.
    pub step: usize,
    pub size: BlockSize,
    pub shift: u32,
    /// Taken from the results.
    pub offset: i32,
}

/// The first value of the input is the one under the first tap.
fn filter<S: Sample, L: Level, const TAPS: usize>(samples: &[S], taps: &[i16; TAPS], pass: Pass, target: &mut [L]) {
    #[cfg(target_arch = "x86_64")]
    if let Some(target) = L::words_mut(target)
        && crate::decoders::common::simd::has_avx2()
    {
        if let Some(samples) = S::bytes(samples) {
            // SAFETY: the processor was just asked for these features.
            return unsafe { avx2::filter_bytes(samples, taps, pass, target) };
        }
        if let Some(samples) = S::words(samples) {
            // SAFETY: the same.
            return unsafe { avx2::filter_words(samples, taps, pass, target) };
        }
    }
    for_all(samples, taps, pass, target, S::get);
}

/// The vertical pass over the results of the horizontal one.
fn filter_again<L: Level, const TAPS: usize>(rows: &[L], size: BlockSize, taps: &[i16; TAPS], target: &mut [L]) {
    let pass = Pass {
        stride: PREDICTION_STRIDE,
        step: PREDICTION_STRIDE,
        size,
        shift: SECOND_SHIFT,
        offset: PREDICTION_OFFSET,
    };
    #[cfg(target_arch = "x86_64")]
    if let (Some(rows), Some(target)) = (L::words(rows), L::words_mut(target))
        && crate::decoders::common::simd::has_avx2()
    {
        // SAFETY: the processor was just asked for these features.
        return unsafe { avx2::filter_words(rows, taps, pass, target) };
    }
    for_all(rows, taps, pass, target, L::get);
}

/// Values that are filtered at once.
const LANES: usize = 8;

fn for_all<T: Copy, L: Level, const TAPS: usize>(
    input: &[T],
    taps: &[i16; TAPS],
    pass: Pass,
    target: &mut [L],
    get: impl Fn(T) -> i32,
) {
    let Pass {
        size,
        step,
        shift,
        offset,
        ..
    } = pass;
    for (y, to) in target.chunks_mut(PREDICTION_STRIDE).take(size.height).enumerate() {
        let from = &input[y * pass.stride..];
        for (x, to) in (0..size.width).step_by(LANES).zip(to.chunks_mut(LANES)) {
            let lanes = LANES.min(size.width - x);
            let mut sums = [0_i32; LANES];
            for (tap, &factor) in taps.iter().enumerate() {
                for (sum, &value) in sums.iter_mut().zip(&from[tap * step + x..][..lanes]) {
                    *sum += get(value) * i32::from(factor);
                }
            }
            for (to, sum) in to.iter_mut().zip(sums) {
                *to = L::new((sum >> shift) - offset);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OFFSET: i16 = PREDICTION_OFFSET as i16;

    #[test]
    fn flat_areas_stay_flat() {
        let samples = [200_u8; 32 * 32];
        let source = Source {
            samples: &samples,
            start: 8 * 32 + 8,
            stride: 32,
        };
        let size = BlockSize { width: 14, height: 5 };
        let mut rows = [0_i16; PREDICTION_STRIDE * 16];
        for x in 0..4 {
            for y in 0..4 {
                let mut target = [0_i16; PREDICTION_STRIDE * 5];
                interpolate_luma(source, size, Fraction { x, y }, 8, &mut rows, &mut target);
                assert!(
                    target
                        .chunks(PREDICTION_STRIDE)
                        .all(|row| row[..14].iter().all(|&value| value == (200 << 6) - OFFSET))
                );
                interpolate_chroma(source, size, Fraction { x: 2 * x, y: y + 4 }, 8, &mut rows, &mut target);
                assert!(
                    target
                        .chunks(PREDICTION_STRIDE)
                        .all(|row| row[..14].iter().all(|&value| value == (200 << 6) - OFFSET))
                );
            }
        }
    }

    /// The filters for all processors and those for this one.
    fn compare<S: Sample, const TAPS: usize>(samples: &[S], taps: &[i16; TAPS], shift: u32) {
        const STRIDE: usize = 70;
        for (step, size) in [
            (1, (2, 3)),
            (1, (12, 4)),
            (1, (64, 5)),
            (STRIDE, (6, 7)),
            (STRIDE, (24, 8)),
            (STRIDE, (64, 2)),
        ] {
            let pass = Pass {
                stride: STRIDE,
                step,
                size: BlockSize {
                    width: size.0,
                    height: size.1,
                },
                shift,
                offset: PREDICTION_OFFSET,
            };
            // nothing is behind the last sample
            let end = (size.1 - 1) * STRIDE + (TAPS - 1) * step + size.0;
            let samples = &samples[samples.len() - end..];
            let mut results = [[0_i16; 8 * PREDICTION_STRIDE]; 2];
            for_all(samples, taps, pass, &mut results[0], S::get);
            filter(samples, taps, pass, &mut results[1]);
            let [expected, found] = results
                .each_ref()
                .map(|rows| rows.chunks(PREDICTION_STRIDE).take(size.1));
            for (expected, found) in expected.zip(found) {
                assert_eq!(expected[..size.0], found[..size.0], "{pass:?}");
            }
        }
    }

    #[test]
    fn all_processors_get_the_same() {
        let mut state = 1_u32;
        let random: Vec<u16> = (0..2000)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                // mostly the ends of the range
                [0, u16::MAX, (state >> 16) as u16][(state >> 8) as usize % 3]
            })
            .collect();
        let bytes: Vec<u8> = random.iter().map(|&sample| sample as u8).collect();
        let words: Vec<u16> = random.iter().map(|&sample| sample >> 6).collect();
        for taps in &LUMA {
            compare(&bytes, taps, 0);
            compare(&words, taps, 2);
        }
        for taps in &CHROMA {
            compare(&bytes, taps, 0);
            compare(&words, taps, 2);
        }
    }

    #[test]
    fn half_way_between_two_halves() {
        let samples: [u8; 256] = std::array::from_fn(|index| if index % 16 < 8 { 0 } else { 64 });
        let source = Source {
            samples: &samples,
            start: 3 * 16 + 4,
            stride: 16,
        };
        let size = BlockSize { width: 8, height: 1 };
        let mut target = [0_i16; PREDICTION_STRIDE];
        interpolate_luma(source, size, Fraction { x: 2, y: 0 }, 8, &mut [], &mut target);
        assert_eq!(
            target[..8],
            [-64, 192, -512, 2048, 4608, 3904, 4160, 4096].map(|value: i16| value - OFFSET)
        );
    }
}
