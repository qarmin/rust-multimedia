//! Motion compensation with half and quarter samples.

use super::motion::{Motion, Shape, Vector};
use crate::decoders::common::blocks::picture::{
    HalfSamples, Lines, MACROBLOCK, PATCH, Patch, Plane, Target, fetch, predict_half,
};

/// Samples that the filter reaches over on each side.
const REACH: usize = 3;
type Extended = [i32; MACROBLOCK + 1 + 2 * REACH];

/// How samples between those of the reference are made.
#[derive(Clone, Copy)]
pub(super) struct Precision {
    pub(super) quarter_sample: bool,
    pub(super) round_down: bool,
}

/// Filters one line of `size` + 1 samples to `size` ones at a half or a quarter, `fraction` being 1 to 3 of 4.
/// Samples outside the line mirror those inside.
#[inline]
fn filter_line(line: &mut Extended, size: usize, fraction: i32, round_down: i32) -> [u8; MACROBLOCK] {
    for step in 0..REACH {
        line[REACH - 1 - step] = line[REACH + step];
        line[REACH + size + 1 + step] = line[REACH + size - step];
    }
    let mut out = [0; MACROBLOCK];
    for (index, out) in out.iter_mut().enumerate().take(size) {
        let at = |offset: usize| line[index + offset];
        let sum = 20 * (at(3) + at(4)) - 6 * (at(2) + at(5)) + 3 * (at(1) + at(6)) - (at(0) + at(7));
        let half = ((sum + 16 - round_down) >> 5).clamp(0, 255);
        *out = match fraction {
            1 => (half + at(3) + 1 - round_down) >> 1,
            3 => (half + at(4) + 1 - round_down) >> 1,
            _ => half,
        } as u8;
    }
    out
}

fn interpolate_quarter(
    patch: &mut Patch,
    [fraction_x, fraction_y]: Vector,
    round_down: bool,
    (width, height): (usize, usize),
    target: &mut Target<'_>,
) {
    let round_down = i32::from(round_down);
    if fraction_x != 0 {
        for row in patch.iter_mut().take(height + 1) {
            let mut line = [0; MACROBLOCK + 1 + 2 * REACH];
            line[REACH..=REACH + width]
                .iter_mut()
                .zip(&*row)
                .for_each(|(to, &from)| *to = i32::from(from));
            let filtered = filter_line(&mut line, width, fraction_x, round_down);
            row[..width].copy_from_slice(&filtered[..width]);
        }
    }
    if fraction_y != 0 {
        for column in 0..width {
            let mut line = [0; MACROBLOCK + 1 + 2 * REACH];
            for (to, row) in line[REACH..=REACH + height].iter_mut().zip(&*patch) {
                *to = i32::from(row[column]);
            }
            let filtered = filter_line(&mut line, height, fraction_y, round_down);
            for (row, value) in patch.iter_mut().zip(filtered).take(height) {
                row[column] = value;
            }
        }
    }
    for (row, values) in patch.iter().take(height).enumerate() {
        target.put_row(row, &std::array::from_fn(|x| values[x]), width);
    }
}

/// Where a block comes from and how large it is.
struct Source<'p> {
    plane: &'p Plane,
    lines: Lines,
    position: (usize, usize),
    size: (usize, usize),
}

impl Source<'_> {
    fn corner(&self, vector: Vector, shift: u32) -> (i32, i32) {
        let (x, y) = self.position;
        (x as i32 + (vector[0] >> shift), y as i32 + (vector[1] >> shift))
    }

    fn halves(&self, vector: Vector, round_down: bool, target: &mut Target<'_>) {
        let block = HalfSamples {
            position: self.corner(vector, 1),
            fractions: (vector[0] & 1 != 0, vector[1] & 1 != 0),
            size: self.size,
            round_down,
        };
        predict_half(self.plane, self.lines, &block, target);
    }

    fn luma(&self, vector: Vector, precision: Precision, target: &mut Target<'_>) {
        if !precision.quarter_sample {
            return self.halves(vector, precision.round_down, target);
        }
        let mut patch = [[0; PATCH]; PATCH];
        let (width, height) = self.size;
        fetch(
            self.plane,
            self.lines,
            self.corner(vector, 2),
            (width + 1, height + 1),
            &mut patch,
        );
        let fractions = vector.map(|part| part & 3);
        interpolate_quarter(&mut patch, fractions, precision.round_down, self.size, target);
    }
}

/// Vectors that a block with overlapped motion compensation takes samples with: its own and those of the blocks around
/// it.
#[cfg(feature = "h263")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Overlap {
    pub(super) own: Vector,
    pub(super) above: Vector,
    pub(super) below: Vector,
    pub(super) left: Vector,
    pub(super) right: Vector,
}

/// Figure F.3 of H.263: weights of the samples taken with the vectors above and below.
#[cfg(feature = "h263")]
#[rustfmt::skip]
const VERTICAL_WEIGHTS: [[u16; 8]; 8] = [
    [2, 2, 2, 2, 2, 2, 2, 2],
    [1, 1, 2, 2, 2, 2, 1, 1],
    [1, 1, 1, 1, 1, 1, 1, 1],
    [1, 1, 1, 1, 1, 1, 1, 1],
    [1, 1, 1, 1, 1, 1, 1, 1],
    [1, 1, 1, 1, 1, 1, 1, 1],
    [1, 1, 2, 2, 2, 2, 1, 1],
    [2, 2, 2, 2, 2, 2, 2, 2],
];

/// Figure F.4: those of the samples taken with the vectors on the left and the right. What is left of 8 is the weight of
/// the own vector.
#[cfg(feature = "h263")]
#[rustfmt::skip]
const HORIZONTAL_WEIGHTS: [[u16; 8]; 8] = [
    [2, 1, 1, 1, 1, 1, 1, 2],
    [2, 2, 1, 1, 1, 1, 2, 2],
    [2, 2, 1, 1, 1, 1, 2, 2],
    [2, 2, 1, 1, 1, 1, 2, 2],
    [2, 2, 1, 1, 1, 1, 2, 2],
    [2, 2, 1, 1, 1, 1, 2, 2],
    [2, 2, 1, 1, 1, 1, 2, 2],
    [2, 1, 1, 1, 1, 1, 1, 2],
];

/// Predicts the 8x8 block of luma at `position`, each sample as a weighted mean of three (annex F of H.263).
#[cfg(feature = "h263")]
pub(super) fn predict_overlapped(
    plane: &Plane,
    overlap: &Overlap,
    round_down: bool,
    position: (usize, usize),
    out: &mut Plane,
) {
    const SIZE: usize = MACROBLOCK / 2;
    let source = Source {
        plane,
        lines: Lines::Frame,
        position,
        size: (SIZE, SIZE),
    };
    let taken = |vector: Vector| {
        let mut samples = [0_u8; SIZE * SIZE];
        let mut target = Target {
            samples: &mut samples,
            stride: SIZE,
            averages: false,
        };
        source.halves(vector, round_down, &mut target);
        samples
    };
    let own = taken(overlap.own);
    let [above, below] = [overlap.above, overlap.below].map(taken);
    let [left, right] = [overlap.left, overlap.right].map(taken);
    let start = position.1 * out.width + position.0;
    for (y, line) in out.samples[start..].chunks_mut(out.width).take(SIZE).enumerate() {
        for (x, sample) in line.iter_mut().take(SIZE).enumerate() {
            let at = y * SIZE + x;
            let vertical = if y < SIZE / 2 { above[at] } else { below[at] };
            let horizontal = if x < SIZE / 2 { left[at] } else { right[at] };
            let weights = [VERTICAL_WEIGHTS[y][x], HORIZONTAL_WEIGHTS[y][x]];
            let sum = u16::from(own[at]) * (8 - weights[0] - weights[1])
                + u16::from(vertical) * weights[0]
                + u16::from(horizontal) * weights[1];
            *sample = ((sum + 4) / 8) as u8;
        }
    }
}

/// A sum of the vectors of four blocks as a chroma vector: sixteenths go to the nearest half sample.
const fn quarters_to_chroma(sum: i32) -> i32 {
    let nearest = match sum & 15 {
        0..=2 => 0,
        3..=13 => 1,
        _ => 2,
    };
    ((sum >> 4) << 1) + nearest
}

pub(super) const fn whole_to_chroma(part: i32) -> i32 {
    (part >> 1) | (part & 1)
}

/// Predicts the macroblock at (`column`, `row`) of a picture from one reference.
pub(super) fn predict(
    planes: &[Plane; 3],
    motion: &Motion,
    precision: Precision,
    (column, row): (usize, usize),
    averages: bool,
    [out, out_chroma @ ..]: &mut [Plane; 3],
) {
    let (x, y) = (column * MACROBLOCK, row * MACROBLOCK);
    let start = y * out.width + x;
    let [luma, chroma @ ..] = planes;
    let in_halves = |part: i32| if precision.quarter_sample { part / 2 } else { part };
    let mut predict_chroma = |vector: Vector, lines: Lines, first: usize, step: usize| {
        for (plane, out) in chroma.iter().zip(&mut *out_chroma) {
            let source = Source {
                plane,
                lines,
                position: (x / 2, y / 2 / step),
                size: (MACROBLOCK / 2, MACROBLOCK / 2 / step),
            };
            let mut target = Target {
                samples: &mut out.samples[(y / 2 + first) * out.width + x / 2..],
                stride: step * out.width,
                averages,
            };
            source.halves(vector, precision.round_down, &mut target);
        }
    };
    match motion.shape {
        Shape::Whole => {
            let vector = motion.vectors[0];
            predict_chroma(vector.map(|part| whole_to_chroma(in_halves(part))), Lines::Frame, 0, 1);
            let source = Source {
                plane: luma,
                lines: Lines::Frame,
                position: (x, y),
                size: (MACROBLOCK, MACROBLOCK),
            };
            let mut target = Target {
                samples: &mut out.samples[start..],
                stride: out.width,
                averages,
            };
            source.luma(vector, precision, &mut target);
        }
        Shape::Quarters => {
            let sum = |axis: usize| motion.vectors.iter().map(|vector| in_halves(vector[axis])).sum();
            predict_chroma([sum(0), sum(1)].map(quarters_to_chroma), Lines::Frame, 0, 1);
            for (block, &vector) in motion.vectors.iter().enumerate() {
                let (left, top) = (block % 2 * 8, block / 2 * 8);
                let source = Source {
                    plane: luma,
                    lines: Lines::Frame,
                    position: (x + left, y + top),
                    size: (8, 8),
                };
                let mut target = Target {
                    samples: &mut out.samples[start + top * out.width + left..],
                    stride: out.width,
                    averages,
                };
                source.luma(vector, precision, &mut target);
            }
        }
        Shape::Fields(from_bottom) => {
            for (field, (&vector, is_bottom)) in motion.vectors.iter().zip(from_bottom).enumerate() {
                let lines = Lines::of_field(is_bottom);
                let vertical = if precision.quarter_sample {
                    vector[1] >> 1
                } else {
                    vector[1]
                };
                let chroma_vector = [in_halves(vector[0]), vertical].map(whole_to_chroma);
                predict_chroma(chroma_vector, lines, field, 2);
                // ffmpeg, the only encoder known to write quarter samples of fields, filters them 8 samples wide
                for left in [0, 8] {
                    let source = Source {
                        plane: luma,
                        lines,
                        position: (x + left, y / 2),
                        size: (8, 8),
                    };
                    let mut target = Target {
                        samples: &mut out.samples[start + field * out.width + left..],
                        stride: 2 * out.width,
                        averages,
                    };
                    source.luma(vector, precision, &mut target);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_pictures_stay_flat() {
        let planes = [32, 16, 16].map(|size| Plane {
            samples: vec![100; size * size],
            width: size,
            height: size,
        });
        for quarter_sample in [false, true] {
            for shape in [Shape::Whole, Shape::Quarters, Shape::Fields([true, false])] {
                let motion = Motion {
                    shape,
                    vectors: [[5, -7], [3, 3], [-90, 1], [2, 80]],
                };
                let precision = Precision {
                    quarter_sample,
                    round_down: true,
                };
                let mut out = [32, 16, 16].map(|size| Plane::new(size, size));
                predict(&planes, &motion, precision, (1, 1), false, &mut out);
                for Plane { samples, width, .. } in out {
                    let is_inside = |index: usize| index / width >= width / 2 && index % width >= width / 2;
                    let expected = |index| if is_inside(index) { 100 } else { 0 };
                    assert!(
                        samples
                            .iter()
                            .enumerate()
                            .all(|(index, &sample)| sample == expected(index))
                    );
                }
            }
        }
    }

    #[cfg(feature = "h263")]
    #[test]
    fn overlapped_blocks_mix_their_neighbours() {
        const FRAME: usize = 48;
        let plane = Plane {
            samples: (0..FRAME * FRAME).map(|at| (at / FRAME * 5) as u8).collect(),
            width: FRAME,
            height: FRAME,
        };
        let still = Overlap {
            own: [0; 2],
            above: [0; 2],
            below: [0; 2],
            left: [0; 2],
            right: [0; 2],
        };
        let predict = |overlap: &Overlap| {
            let mut out = Plane::new(FRAME, FRAME);
            predict_overlapped(&plane, overlap, false, (16, 16), &mut out);
            let samples: Vec<u8> = (0..8).map(|y| out.samples[(16 + y) * FRAME + 16]).collect();
            samples
        };
        assert_eq!(predict(&still), [80, 85, 90, 95, 100, 105, 110, 115]);
        // 8 lines further down are 40 more, of which the first line takes 2 of 8 and the next three 1 of 8
        let moved = Overlap {
            above: [0, 16],
            ..still
        };
        assert_eq!(predict(&moved), [90, 90, 95, 100, 100, 105, 110, 115]);
    }

    #[test]
    fn four_equal_vectors_have_the_chroma_vector_of_one() {
        for part in -70..70 {
            assert_eq!(quarters_to_chroma(4 * part), whole_to_chroma(part));
        }
    }
}
