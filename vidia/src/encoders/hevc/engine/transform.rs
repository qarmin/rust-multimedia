//! Forward transforms. The specification has only the inverse ones; these use the same matrices, with shifts that keep every stage in 16 bits.

#[cfg(target_arch = "x86_64")]
mod avx2;

use crate::decoders::hevc::steps::{FACTORS, SINES};

const LARGEST: usize = 32;
/// Columns that are transformed at once.
const LANES: usize = 16;
/// By which the results of both stages are too large, less the binary logarithm of the side.
const FIRST_GROWTH: usize = 1;
const SECOND_GROWTH: usize = 6;
const SINE_SECOND_SHIFT: u32 = 8;
const LEAST_DEPTH: u32 = 8;

/// Turns a residual into coefficients, both in rows. Those of samples of any depth are equally large.
pub fn forward_cosine(residual: &[i16], log2_side: usize, depth: u32, output: &mut [i16]) {
    let shifts = [
        log2_side - FIRST_GROWTH + (depth - LEAST_DEPTH) as usize,
        log2_side + SECOND_GROWTH,
    ];
    #[cfg(target_arch = "x86_64")]
    if crate::decoders::common::simd::has_avx2() {
        let shifts = shifts.map(|shift| shift as u32);
        // SAFETY: the processor was just asked for these features.
        return unsafe { avx2::forward(residual, log2_side, shifts, output) };
    }
    forward_portable(residual, log2_side, shifts, output);
}

fn forward_portable(residual: &[i16], log2_side: usize, shifts: [usize; 2], output: &mut [i16]) {
    match log2_side {
        2 => forward::<4, 16, 4>(residual, shifts, output),
        3 => forward::<8, 64, 8>(residual, shifts, output),
        4 => forward::<16, 256, LANES>(residual, shifts, output),
        _ => forward::<32, 1024, LANES>(residual, shifts, output),
    }
}

#[inline(always)]
fn forward<const SIDE: usize, const AREA: usize, const WIDTH: usize>(
    residual: &[i16],
    shifts: [usize; 2],
    output: &mut [i16],
) {
    let mut turned = [0_i16; AREA];
    for column in (0..SIDE).step_by(WIDTH) {
        stage::<SIDE, WIDTH>(&residual[column..], &mut turned[column * SIDE..], shifts[0]);
    }
    for column in (0..SIDE).step_by(WIDTH) {
        stage::<SIDE, WIDTH>(&turned[column..], &mut output[column * SIDE..], shifts[1]);
    }
}

/// Transforms neighbouring columns at once. The result is turned: every column of the input becomes a row.
#[inline(always)]
fn stage<const SIDE: usize, const WIDTH: usize>(input: &[i16], output: &mut [i16], shift: usize) {
    let input: [[i16; WIDTH]; SIDE] =
        std::array::from_fn(|row| *input[row * SIDE..].first_chunk().expect("a whole row"));
    let round = 1 << (shift - 1);
    let mut store = |frequency: usize, sums: &[i32; WIDTH]| {
        for (lane, &sum) in sums.iter().enumerate() {
            output[lane * SIDE + frequency] =
                ((sum + round) >> shift).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        }
    };
    // odd frequencies need the differences of mirrored samples only, for the even ones their sums go into a transform of half the size
    let mut half = SIDE / 2;
    let mut samples = [[0_i32; WIDTH]; LARGEST / 2];
    // these are most of the work and fit into 16 bits, but for the largest contrasts there are
    let mut differences = [[0_i16; WIDTH]; LARGEST / 2];
    for sample in 0..half {
        for lane in 0..WIDTH {
            let (one, other) = (input[sample][lane], input[SIDE - 1 - sample][lane]);
            differences[sample][lane] = one.saturating_sub(other);
            samples[sample][lane] = i32::from(one) + i32::from(other);
        }
    }
    odd_frequencies::<i16, SIDE, WIDTH>(&differences[..half], &mut store);
    while half > 1 {
        half /= 2;
        let mut differences = [[0_i32; WIDTH]; LARGEST / 4];
        for sample in 0..half {
            for lane in 0..WIDTH {
                let (one, other) = (samples[sample][lane], samples[2 * half - 1 - sample][lane]);
                differences[sample][lane] = one - other;
                samples[sample][lane] = one + other;
            }
        }
        odd_frequencies::<i32, SIDE, WIDTH>(&differences[..half], &mut store);
    }
    store(0, &samples[0].map(|sum| sum * FACTORS[0][0]));
}

/// The frequencies that depend on this many differences.
#[inline(always)]
fn odd_frequencies<T: Copy + Into<i32>, const SIDE: usize, const WIDTH: usize>(
    differences: &[[T; WIDTH]],
    store: &mut impl FnMut(usize, &[i32; WIDTH]),
) {
    let step = SIDE / 2 / differences.len();
    for frequency in (step..SIDE).step_by(2 * step) {
        let mut sums = [0_i32; WIDTH];
        for (differences, &factor) in differences.iter().zip(&FACTORS[frequency * (LARGEST / SIDE)]) {
            for (sum, &difference) in sums.iter_mut().zip(differences) {
                *sum += difference.into() * factor;
            }
        }
        store(frequency, &sums);
    }
}

/// The transform of luma blocks of 4x4 with intra prediction.
pub fn forward_sine(residual: &[i16; 16], depth: u32, output: &mut [i16]) {
    let turned = sine_stage(residual, 1 + depth - LEAST_DEPTH);
    output[..16].copy_from_slice(&sine_stage(&turned, SINE_SECOND_SHIFT));
}

/// Every column of the input becomes a row.
#[inline]
fn sine_stage(input: &[i16; 16], shift: u32) -> [i16; 16] {
    let mut output = [0; 16];
    for (frequency, factors) in SINES.iter().enumerate() {
        let mut sums = [1 << (shift - 1); 4];
        for (row, &factor) in input.as_chunks::<4>().0.iter().zip(factors) {
            for (sum, &sample) in sums.iter_mut().zip(row) {
                *sum += i32::from(sample) * factor;
            }
        }
        for (column, sum) in sums.into_iter().enumerate() {
            output[column * 4 + frequency] = (sum >> shift) as i16;
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::hevc::steps::{Extent, Precision, inverse_cosine, inverse_sine};

    const DEPTHS: [u32; 2] = [8, 10];

    const fn precision(depth: u32) -> Precision {
        Precision {
            depth,
            is_extended: false,
        }
    }

    fn check(block: &[i16], back: &[i16]) {
        let worst = block.iter().zip(back).map(|(a, b)| (a - b).abs()).max();
        assert!(worst.is_some_and(|worst| worst <= 2), "{worst:?}");
    }

    #[test]
    fn forward_then_inverse_restores_the_block() {
        for (log2_side, depth) in (2..=5).flat_map(|log2_side| DEPTHS.map(|depth| (log2_side, depth))) {
            let side = 1 << log2_side;
            let block: Vec<i16> = (0..side * side)
                .map(|i| ((i * 37 + i / side * 11) % 91) as i16 - 45)
                .collect();
            let mut back = vec![0; side * side];
            forward_cosine(&block, log2_side, depth, &mut back);
            let extent = Extent {
                columns: side,
                rows: side,
            };
            inverse_cosine(&mut back, log2_side, extent, precision(depth));
            check(&block, &back);
        }
        let block: [i16; 16] = std::array::from_fn(|i| (i * i * 7 % 200) as i16 - 100);
        for depth in DEPTHS {
            let mut back = [0; 16];
            forward_sine(&block, depth, &mut back);
            inverse_sine(&mut back, precision(depth));
            check(&block, &back);
        }
    }

    #[test]
    fn all_processors_get_the_same() {
        let mut state = 1_u32;
        for log2_side in 2..=5 {
            for (range, depth) in [(40, 8), (511, 8), (2047, 10)] {
                let block: Vec<i16> = (0..1 << (2 * log2_side))
                    .map(|_| {
                        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        ((state >> 16) % range) as i16 - (range / 2) as i16
                    })
                    .collect();
                let mut results = [vec![0; block.len()], vec![0; block.len()]];
                forward_cosine(&block, log2_side, depth, &mut results[0]);
                let shifts = [log2_side - 1 + depth as usize - 8, log2_side + 6];
                forward_portable(&block, log2_side, shifts, &mut results[1]);
                assert_eq!(results[0], results[1]);
            }
        }
    }

    #[test]
    fn a_flat_block_has_one_coefficient() {
        for log2_side in 2..=5 {
            for (depth, darkest, expected) in [(8, -255, -255 * 128), (10, -1023, -1023 * 32)] {
                let mut output = vec![1; 1 << (2 * log2_side)];
                forward_cosine(&vec![darkest; 1 << (2 * log2_side)], log2_side, depth, &mut output);
                assert_eq!(output[0], expected);
                assert!(output[1..].iter().all(|&value| value == 0));
            }
        }
    }
}
