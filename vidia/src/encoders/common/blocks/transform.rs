//! The 8x8 cosine transform in the scale of MPEG: the DC coefficient is eight times the mean of the block.

use super::Block;

const PRECISION: u32 = 13;
/// Bits of fraction kept between the two passes.
const KEPT: u32 = 3;
/// The two passes together divide by eight, all of it at the end.
const FIRST_SHIFT: u32 = PRECISION - KEPT;
const SECOND_SHIFT: u32 = PRECISION + KEPT + 3;
/// Beyond it the second pass could overflow 32 bits.
const LARGEST: i32 = 1 << 15;

/// cos(k pi / 16) * sqrt(2) for k from 1 to 7. The inverse must give the very samples of the decoders, in `src/decoders/common` and in
/// ffmpeg, or long chains of predicted pictures drift; that is why the fourth is 8191 and not 8192.
const C1: i32 = 11363;
const C2: i32 = 10703;
const C3: i32 = 9633;
const C4: i32 = 8191;
const C5: i32 = 6437;
const C6: i32 = 4433;
const C7: i32 = 2260;
const FORWARD_C4: i32 = 8192;

type Rows<T> = [[T; 8]; 8];

fn transpose<T: Copy>(rows: &Rows<T>) -> Rows<T> {
    std::array::from_fn(|row| std::array::from_fn(|column| rows[column][row]))
}

fn rows_of(block: &Block) -> Rows<i32> {
    std::array::from_fn(|row| std::array::from_fn(|column| block[row * 8 + column]))
}

/// The two passes of the inverse differ only in the shift; the wide one is for coefficients that only a hostile stream or the
/// coarsest quantisers of noise reach.
macro_rules! inverse_pass {
    ($name:ident, $number:ty) => {
        #[inline]
        fn $name<const SHIFT: u32>(rows: &Rows<$number>) -> Rows<$number> {
            let [x0, x1, x2, x3, x4, x5, x6, x7] = rows;
            let combine = |lanes: [&[$number; 8]; 4], factors: [i32; 4]| -> [$number; 8] {
                let factors = factors.map(<$number>::from);
                std::array::from_fn(|lane| {
                    lanes[0][lane] * factors[0]
                        + lanes[1][lane] * factors[1]
                        + lanes[2][lane] * factors[2]
                        + lanes[3][lane] * factors[3]
                })
            };
            let even = [x0, x4, x2, x6];
            let odd = [x1, x3, x5, x7];
            let even = [
                combine(even, [C4, C4, C2, C6]),
                combine(even, [C4, -C4, C6, -C2]),
                combine(even, [C4, -C4, -C6, C2]),
                combine(even, [C4, C4, -C2, -C6]),
            ];
            let odd = [
                combine(odd, [C1, C3, C5, C7]),
                combine(odd, [C3, -C7, -C1, -C5]),
                combine(odd, [C5, -C1, C7, C3]),
                combine(odd, [C7, -C5, C3, -C1]),
            ];
            let mut out = [[0; 8]; 8];
            for row in 0..4 {
                for lane in 0..8 {
                    let rounded = even[row][lane] + (1 << (SHIFT - 1));
                    out[row][lane] = (rounded + odd[row][lane]) >> SHIFT;
                    out[7 - row][lane] = (rounded - odd[row][lane]) >> SHIFT;
                }
            }
            out
        }
    };
}

inverse_pass!(narrow_pass, i32);
inverse_pass!(wide_pass, i64);

/// The differences that a decoder makes of dequantised coefficients.
pub fn inverse(coefficients: &Block) -> Block {
    if coefficients[1..].iter().all(|&value| value == 0) {
        let half = (coefficients[0] * C4 + (1 << (FIRST_SHIFT - 1))) >> FIRST_SHIFT;
        return [(half * C4 + (1 << (SECOND_SHIFT - 1))) >> SECOND_SHIFT; 64];
    }
    let half = transpose(&narrow_pass::<FIRST_SHIFT>(&transpose(&rows_of(coefficients))));
    let largest = half.as_flattened().iter().fold(0, |most, value| most.max(value.abs()));
    let full = if largest <= LARGEST {
        narrow_pass::<SECOND_SHIFT>(&half)
    } else {
        wide_pass::<SECOND_SHIFT>(&half.map(|row| row.map(i64::from))).map(|row| row.map(|value| value as i32))
    };
    std::array::from_fn(|index| full[index / 8][index % 8])
}

#[inline]
fn forward_pass<const SHIFT: u32>(x: &Rows<i32>) -> Rows<i32> {
    let mut out = [[0; 8]; 8];
    for lane in 0..8 {
        let sum: [i32; 4] = std::array::from_fn(|k| x[k][lane] + x[7 - k][lane]);
        let odd: [i32; 4] = std::array::from_fn(|k| x[k][lane] - x[7 - k][lane]);
        let (outer, inner) = (sum[0] + sum[3], sum[1] + sum[2]);
        let (outer_odd, inner_odd) = (sum[0] - sum[3], sum[1] - sum[2]);
        let round = 1 << (SHIFT - 1);
        out[0][lane] = ((outer + inner) * FORWARD_C4 + round) >> SHIFT;
        out[4][lane] = ((outer - inner) * FORWARD_C4 + round) >> SHIFT;
        out[2][lane] = (outer_odd * C2 + inner_odd * C6 + round) >> SHIFT;
        out[6][lane] = (outer_odd * C6 - inner_odd * C2 + round) >> SHIFT;
        out[1][lane] = (odd[0] * C1 + odd[1] * C3 + odd[2] * C5 + odd[3] * C7 + round) >> SHIFT;
        out[3][lane] = (odd[0] * C3 - odd[1] * C7 - odd[2] * C1 - odd[3] * C5 + round) >> SHIFT;
        out[5][lane] = (odd[0] * C5 - odd[1] * C1 + odd[2] * C7 + odd[3] * C3 + round) >> SHIFT;
        out[7][lane] = (odd[0] * C7 - odd[1] * C5 + odd[2] * C3 - odd[3] * C1 + round) >> SHIFT;
    }
    out
}

/// The coefficients of samples or differences of samples of 8 bits.
pub fn forward(block: &Block) -> Block {
    let columns = transpose(&forward_pass::<FIRST_SHIFT>(&rows_of(block)));
    let full = transpose(&forward_pass::<SECOND_SHIFT>(&columns));
    std::array::from_fn(|index| full[index / 8][index % 8])
}

#[cfg(test)]
mod tests {
    use std::f64::consts::PI;

    use super::*;

    fn exact_forward(block: &Block) -> [f64; 64] {
        let scale = |k: usize| if k == 0 { 0.5_f64.sqrt() } else { 1.0 };
        let cosine = |x: usize, k: usize| ((2 * x + 1) as f64 * k as f64 * PI / 16.0).cos() * scale(k);
        std::array::from_fn(|k| {
            let sum: f64 = (0..64)
                .map(|at| f64::from(block[at]) * cosine(at / 8, k / 8) * cosine(at % 8, k % 8))
                .sum();
            sum / 4.0
        })
    }

    #[test]
    fn forward_is_close_to_the_definition_and_inverse_restores() {
        let mut state = 1_u32;
        for limit in [1, 20, 255] {
            for _ in 0..100 {
                let block: Block = std::array::from_fn(|_| {
                    state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    (state >> 8) as i32 % (2 * limit + 1) - limit
                });
                let coefficients = forward(&block);
                for (value, exact) in coefficients.iter().zip(exact_forward(&block)) {
                    assert!((f64::from(*value) - exact).abs() < 0.7, "{value} {exact}");
                }
                let back = inverse(&coefficients);
                assert!(block.iter().zip(&back).all(|(a, b)| (a - b).abs() <= 2));
            }
        }
    }

    #[test]
    fn largest_differences_do_not_overflow() {
        for value in [-255, 255] {
            assert_eq!(forward(&[value; 64])[0], value * 8);
            let board: Block = std::array::from_fn(|at| if (at / 8 + at) % 2 == 0 { value } else { -value });
            let back = inverse(&forward(&board));
            assert!(board.iter().zip(&back).all(|(a, b)| (a - b).abs() <= 1));
        }
        inverse(&[2047; 64]);
        inverse(&[-2048; 64]);
    }
}
