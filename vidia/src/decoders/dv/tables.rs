//! Tables of SMPTE ST 314 clauses 5.2 and 5.3.

use std::{f64::consts::PI, sync::LazyLock};

const SIDE: usize = 8;
const COEFFICIENTS: usize = SIDE * SIDE;

/// How the lines of a block were transformed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// All eight together.
    Frame,
    /// Sums and differences of the lines of both fields.
    Fields,
}

pub(crate) type Map = [[u8; SIDE]; SIDE];

/// Figure 27: place of each coefficient in the order of coding, counted from one.
const FRAME_ORDER: Map = [
    [1, 2, 6, 7, 15, 16, 28, 29],
    [3, 5, 8, 14, 17, 27, 30, 43],
    [4, 9, 13, 18, 26, 31, 42, 44],
    [10, 12, 19, 25, 32, 41, 45, 54],
    [11, 20, 24, 33, 40, 46, 53, 55],
    [21, 23, 34, 39, 47, 52, 56, 61],
    [22, 35, 38, 48, 51, 57, 60, 62],
    [36, 37, 49, 50, 58, 59, 63, 64],
];
const FIELDS_ORDER: Map = [
    [1, 3, 7, 19, 21, 35, 37, 51],
    [5, 9, 17, 23, 33, 39, 49, 53],
    [11, 15, 25, 31, 41, 47, 55, 61],
    [13, 27, 29, 43, 45, 57, 59, 63],
    [2, 4, 8, 20, 22, 36, 38, 52],
    [6, 10, 18, 24, 34, 40, 50, 54],
    [12, 16, 26, 32, 42, 48, 56, 62],
    [14, 28, 30, 44, 46, 58, 60, 64],
];

/// Figure 28: groups of coefficients that share a step.
const FRAME_AREAS: Map = [
    [0, 0, 0, 1, 1, 1, 2, 2],
    [0, 0, 1, 1, 1, 2, 2, 2],
    [0, 1, 1, 1, 2, 2, 2, 3],
    [1, 1, 1, 2, 2, 2, 3, 3],
    [1, 1, 2, 2, 2, 3, 3, 3],
    [1, 2, 2, 2, 3, 3, 3, 3],
    [2, 2, 2, 3, 3, 3, 3, 3],
    [2, 2, 3, 3, 3, 3, 3, 3],
];
const FIELDS_AREAS: Map = [
    [0, 0, 1, 1, 1, 2, 2, 3],
    [0, 1, 1, 2, 2, 2, 3, 3],
    [1, 1, 2, 2, 2, 3, 3, 3],
    [1, 2, 2, 2, 3, 3, 3, 3],
    [0, 0, 1, 1, 2, 2, 2, 3],
    [0, 1, 1, 2, 2, 2, 3, 3],
    [1, 1, 2, 2, 2, 3, 3, 3],
    [1, 2, 2, 3, 3, 3, 3, 3],
];

/// Table 23, whose rows are the same for all classes, only that each class begins further down.
const STEPS: [[u8; 4]; 22] = [
    [1, 1, 1, 1],
    [1, 1, 1, 1],
    [1, 1, 1, 1],
    [1, 1, 1, 1],
    [1, 1, 1, 1],
    [1, 1, 1, 1],
    [1, 1, 1, 1],
    [1, 1, 1, 2],
    [1, 1, 2, 2],
    [1, 1, 2, 2],
    [1, 2, 2, 4],
    [1, 2, 2, 4],
    [2, 2, 4, 4],
    [2, 2, 4, 4],
    [2, 4, 4, 8],
    [2, 4, 4, 8],
    [4, 4, 8, 8],
    [4, 4, 8, 8],
    [4, 8, 8, 16],
    [4, 8, 8, 16],
    [8, 8, 16, 16],
    [8, 8, 16, 16],
];
const FIRST_ROWS: [usize; 4] = [0, 3, 6, 5];
const FINEST: usize = 15;
/// Its coefficients lose their last bit before they are divided.
const LARGE_CLASS: usize = 3;

/// Steps of the four areas for the number of a macroblock, from 0 to 15, and the class of a block, from 0 to 3.
pub(crate) fn steps(number: usize, class: usize) -> [f32; 4] {
    let scale = if class == LARGE_CLASS { 2.0 } else { 1.0 };
    STEPS[FIRST_ROWS[class] + FINEST - number].map(|step| f32::from(step) * scale)
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Place {
    pub(crate) row: u8,
    pub(crate) column: u8,
    pub(crate) area: u8,
    /// What a step of one is worth in a coefficient of the transform without weights.
    pub(crate) scale: f32,
}

#[derive(Debug)]
pub(crate) struct Scan([Place; COEFFICIENTS]);

impl Scan {
    pub(crate) fn of(mode: Mode) -> &'static Self {
        static SCANS: LazyLock<[Scan; 2]> = LazyLock::new(|| {
            [
                Scan::new(&FRAME_ORDER, &FRAME_AREAS, |row| row),
                Scan::new(&FIELDS_ORDER, &FIELDS_AREAS, |row| row % 4 * 2),
            ]
        });
        &SCANS[mode as usize]
    }

    /// For high definition, where all coefficients of a block have one step, by a multiple of the numbers of SMPTE ST 370
    /// that divide the coefficients.
    pub(crate) fn high(matrix: &Map, multiple: u8) -> Self {
        const UNIT: f32 = 32.0;
        Self::with(&FRAME_ORDER, |row, column| {
            (0, f32::from(matrix[row][column]) * f32::from(multiple) / UNIT)
        })
    }

    fn new(order: &Map, areas: &Map, weight_row: impl Fn(usize) -> usize) -> Self {
        Self::with(order, |row, column| {
            let scale = 2.0 / (weight(column) * weight(weight_row(row)));
            (areas[row][column], scale as f32)
        })
    }

    /// From the area and the scale of each row and column.
    fn with(order: &Map, value: impl Fn(usize, usize) -> (u8, f32)) -> Self {
        let mut places = [Place::default(); COEFFICIENTS];
        for (row, numbers) in order.iter().enumerate() {
            for (column, &number) in numbers.iter().enumerate() {
                let (area, scale) = value(row, column);
                places[usize::from(number) - 1] = Place {
                    row: row as u8,
                    column: column as u8,
                    area,
                    scale,
                };
            }
        }
        Self(places)
    }

    pub(crate) fn get(&self, index: usize) -> Option<&Place> {
        self.0.get(index)
    }
}

/// `w` of clause 5.2.2.
fn weight(frequency: usize) -> f64 {
    let cosine = |sixteenths: f64| (sixteenths * PI / 16.0).cos();
    match frequency {
        0 => 1.0,
        1 => cosine(4.0) / (4.0 * cosine(7.0) * cosine(2.0)),
        2 => cosine(4.0) / (2.0 * cosine(6.0)),
        3 => 1.0 / (2.0 * cosine(5.0)),
        4 => 7.0 / 8.0,
        5 => cosine(4.0) / cosine(3.0),
        6 => cosine(4.0) / cosine(2.0),
        _ => cosine(4.0) / cosine(1.0),
    }
}

/// Turns a column of coefficients of [`Mode::Fields`] into one of [`Mode::Frame`] with the same samples: by rows of the
/// result, then of the coefficients.
pub(crate) fn fields_to_frame() -> &'static [[f32; SIDE]; SIDE] {
    static MATRIX: LazyLock<[[f32; SIDE]; SIDE]> = LazyLock::new(|| {
        let norm = |frequency: usize| if frequency == 0 { 0.5 / 2_f64.sqrt() } else { 0.5 };
        let cosine = |frequency: usize, sample: usize, count: usize| {
            (PI * (frequency * (2 * sample + 1)) as f64 / (2 * count) as f64).cos()
        };
        // a sample for one coefficient of the sums or, in the lower half, of the differences
        let sample = |line: usize, coefficient: usize| {
            let frequency = coefficient % 4;
            let sign = if coefficient >= 4 && line % 2 == 1 { -1.0 } else { 1.0 };
            sign * norm(frequency) * cosine(frequency, line / 2, 4)
        };
        std::array::from_fn(|row| {
            std::array::from_fn(|coefficient| {
                let lines = 0..SIDE;
                lines
                    .map(|line| norm(row) * cosine(row, line, SIDE) * sample(line, coefficient))
                    .sum::<f64>() as f32
            })
        })
    });
    &MATRIX
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_place_comes_once() {
        for order in [FRAME_ORDER, FIELDS_ORDER] {
            let mut numbers = order.concat();
            numbers.sort_unstable();
            assert!(numbers.iter().copied().eq(1..=64));
        }
    }

    #[test]
    fn steps_follow_the_table() {
        assert_eq!(steps(15, 0), [1.0; 4]);
        assert_eq!(steps(0, 0), [2.0, 4.0, 4.0, 8.0]);
        assert_eq!(steps(3, 1), [2.0, 4.0, 4.0, 8.0]);
        assert_eq!(steps(0, 2), [8.0, 8.0, 16.0, 16.0]);
        assert_eq!(steps(0, 3), [16.0, 16.0, 32.0, 32.0]);
    }

    #[test]
    fn a_flat_block_is_flat_in_both_modes() {
        for (row, line) in fields_to_frame().iter().enumerate() {
            assert!((line[0] - if row == 0 { 1.0 } else { 0.0 }).abs() < 1e-6);
        }
    }
}
