//! Pictures of whole macroblocks: prediction with vectors (RFC 6386, section 18) and the search for them.

use crate::{
    decoders::vp8::{
        rebuilding,
        tables::{SIX_TAP, TAPS},
    },
    encoders::{
        common::{Frame, kernels},
        vp8::{canvas::Square, halves::Halves},
    },
};

pub const MB: usize = 16;
const BORDER: usize = 48;
pub const TAPS_BEFORE: usize = 2;
const WINDOW: usize = MB + TAPS - 1;
/// How far outside the picture a searched block may begin or end, in samples.
const OUTSIDE: i32 = 24;
const MAX_MOVES: usize = 16;
const WHOLE: i32 = 4;
/// Halves and quarters.
const FRACTIONS: [i32; 2] = [2, 1];
/// In eighths of a sample.
const HALF: i32 = 4;
const BESIDE: [[i32; 2]; 4] = [[-1, 0], [1, 0], [0, -1], [0, 1]];
const AROUND: [[i32; 2]; 8] = [[-1, 0], [1, 0], [0, -1], [0, 1], [-1, -1], [1, -1], [-1, 1], [1, 1]];

/// Row and column in quarters of a luma sample.
pub type Vector = [i32; 2];

/// Samples with repeated edges around them.
pub struct Plane {
    samples: Vec<u8>,
    stride: usize,
    pub width: usize,
    pub height: usize,
    /// Only of luma that a search goes over.
    halves: Option<Halves>,
}

impl Plane {
    /// The picture begins with `source`, of which every row has `stride` samples; what is missing repeats the edges.
    fn new(source: &[u8], (stride, rows): (usize, usize), (width, height): (usize, usize)) -> Self {
        let line = width + 2 * BORDER;
        let mut samples = Vec::with_capacity(line * (height + 2 * BORDER));
        for y in 0..height + 2 * BORDER {
            let row = &source[y.saturating_sub(BORDER).min(rows - 1) * stride..][..stride];
            samples.resize(samples.len() + BORDER, row[0]);
            samples.extend_from_slice(row);
            samples.resize(line * (y + 1), row[stride - 1]);
        }
        Self {
            samples,
            stride: line,
            width,
            height,
            halves: None,
        }
    }

    const fn offset(&self, x: i32, y: i32) -> usize {
        (y + BORDER as i32) as usize * self.stride + (x + BORDER as i32) as usize
    }

    fn from(&self, x: i32, y: i32) -> &[u8] {
        &self.samples[self.offset(x, y)..]
    }

    /// What lies at `x`, `y` moved by a vector in eighths of a sample, when that was filtered beforehand.
    fn stored(&self, x: usize, y: usize, [row, column]: [i32; 2]) -> Option<&[u8]> {
        let offset = self.offset(x as i32 + (column >> 3), y as i32 + (row >> 3));
        let samples = match (column & 7, row & 7) {
            (0, 0) => &self.samples,
            (across @ (0 | HALF), down @ (0 | HALF)) => self.halves.as_ref()?.samples(across != 0, down != 0),
            _ => return None,
        };
        Some(&samples[offset..])
    }

    pub fn block<const N: usize>(&self, x: i32, y: i32) -> [[u8; N]; N] {
        self.copy(self.from(x, y))
    }

    fn copy<const N: usize>(&self, source: &[u8]) -> [[u8; N]; N] {
        std::array::from_fn(|row| {
            *source[row * self.stride..]
                .first_chunk()
                .expect("blocks end inside the border")
        })
    }

    /// The block at `x`, `y` moved by a vector in eighths of a sample.
    pub fn predict<const N: usize>(&self, x: usize, y: usize, [row, column]: [i32; 2]) -> [[u8; N]; N] {
        if let Some(source) = self.stored(x, y, [row, column]) {
            return self.copy(source);
        }
        let (x, y) = (x as i32 + (column >> 3), y as i32 + (row >> 3));
        let (across, down) = ((column & 7) as usize, (row & 7) as usize);
        #[cfg(target_arch = "x86_64")]
        if is_x86_feature_detected!("avx2") {
            // SAFETY: the processor has AVX2
            return unsafe { self.between_avx2((x, y), (across, down)) };
        }
        self.between((x, y), (across, down))
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn between_avx2<const N: usize>(&self, at: (i32, i32), eighths: (usize, usize)) -> [[u8; N]; N] {
        self.between(at, eighths)
    }

    /// The block at a position between whole samples, given with its part in eighths.
    #[expect(clippy::inline_always, reason = "compiled for AVX2 inside of `between_avx2`")]
    #[inline(always)]
    fn between<const N: usize>(&self, (x, y): (i32, i32), (across, down): (usize, usize)) -> [[u8; N]; N] {
        let before = if down == 0 { 0 } else { TAPS_BEFORE };
        let lines = if down == 0 { N } else { N + TAPS - 1 };
        let mut rows = [[0_u8; N]; WINDOW];
        for (line, out) in rows[..lines].iter_mut().enumerate() {
            let y = y + line as i32 - before as i32;
            if across == 0 {
                *out = *self.from(x, y).first_chunk().expect("blocks end inside the border");
            } else {
                let source = &self.from(x - TAPS_BEFORE as i32, y)[..N + TAPS - 1];
                *out = filter(&SIX_TAP[across], |tap| {
                    source[tap..].first_chunk().expect("a row with its taps")
                });
            }
        }
        if down == 0 {
            return std::array::from_fn(|line| rows[line]);
        }
        let mut out = [[0; N]; N];
        for (line, out) in out.iter_mut().enumerate() {
            *out = filter(&SIX_TAP[down], |tap| &rows[line + tap]);
        }
        out
    }
}

const SHIFT: u32 = 7;
/// Keeps sums, which reach from -19 to 147 times the largest sample, above zero and inside of 16 bits.
const LIFT: u16 = 64;
/// What a sum of samples begins with.
pub const START: u16 = (LIFT << SHIFT) + (1 << (SHIFT - 1));

/// The sample that a sum stands for.
#[inline]
pub fn rounded(sum: u16) -> u8 {
    (sum >> SHIFT).saturating_sub(LIFT).min(255) as u8
}

#[expect(clippy::inline_always, reason = "compiled for AVX2 inside of `between_avx2`")]
#[inline(always)]
fn filter<'a, const N: usize>(taps: &[i16; TAPS], row: impl Fn(usize) -> &'a [u8; N]) -> [u8; N] {
    let mut sums = [START; N];
    for (tap, &factor) in taps.iter().enumerate() {
        for (sum, &sample) in sums.iter_mut().zip(row(tap)) {
            *sum = sum.wrapping_add(factor.cast_unsigned().wrapping_mul(u16::from(sample)));
        }
    }
    sums.map(rounded)
}

pub struct Picture {
    pub planes: [Plane; 3],
}

impl Picture {
    pub fn columns(&self) -> usize {
        self.planes[0].width / MB
    }

    pub fn rows(&self) -> usize {
        self.planes[0].height / MB
    }

    /// `planes` have the size of the picture, which is brought to whole macroblocks.
    pub fn new(planes: [&[u8]; 3], width: usize, height: usize) -> Self {
        let whole = (width.next_multiple_of(MB), height.next_multiple_of(MB));
        let half = (width.div_ceil(2), height.div_ceil(2));
        Self {
            planes: [
                Plane::new(planes[0], (width, height), whole),
                Plane::new(planes[1], half, (whole.0 / 2, whole.1 / 2)),
                Plane::new(planes[2], half, (whole.0 / 2, whole.1 / 2)),
            ],
        }
    }

    /// Filters the luma between its samples, for searches in it.
    pub fn searched(mut self, threads: usize) -> Self {
        let luma = &mut self.planes[0];
        luma.halves = Some(Halves::of(&luma.samples, luma.stride, threads));
        self
    }

    /// Between the samples of this picture and those of a decoded one of the same size.
    pub fn squared_error(&self, decoded: &rebuilding::Picture) -> u64 {
        let planes = self.planes.iter().zip(&decoded.planes);
        planes
            .flat_map(|(plane, decoded)| {
                let rows = decoded.samples.chunks(decoded.width).enumerate();
                rows.map(|(y, row)| {
                    let source = &plane.from(0, y as i32)[..row.len()];
                    let squares = source.iter().zip(row).map(|(&a, &b)| u32::from(a.abs_diff(b)).pow(2));
                    u64::from(squares.sum::<u32>())
                })
            })
            .sum()
    }

    pub fn from_frame(frame: &Frame) -> Self {
        let [luma, u, v] = &frame.planes;
        Self::new([luma, u, v], frame.width as usize, frame.height as usize)
    }

    /// The samples of a decoded picture that are shown.
    #[cfg(test)]
    pub fn cropped(&self, width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        for (plane, (width, height)) in self.planes.iter().zip([
            (width, height),
            (width.div_ceil(2), height.div_ceil(2)),
            (width.div_ceil(2), height.div_ceil(2)),
        ]) {
            for y in 0..height {
                out.extend_from_slice(&plane.from(0, y as i32)[..width as usize]);
            }
        }
        out
    }
}

pub type Luma = Square<MB>;

pub fn difference<const N: usize>(a: &Square<N>, b: &Square<N>) -> u32 {
    difference_within(a, (b.as_flattened(), N), u32::MAX)
}

/// From `limit` on the result may be too small, but not below it.
fn difference_within<const N: usize>(target: &Square<N>, block: (&[u8], usize), limit: u32) -> u32 {
    kernels::sad((target.as_flattened(), N), block, (N, N), limit)
}

/// Sum of the differences from the mean, about what an intra block has to code.
pub fn deviation(target: &Luma) -> u32 {
    let samples = target.as_flattened();
    let mean = (samples.iter().map(|&value| u32::from(value)).sum::<u32>() / samples.len() as u32) as u8;
    samples.iter().map(|&value| u32::from(value.abs_diff(mean))).sum()
}

pub const WIDE_STEPS: &[i32] = &[16, 8, 4, 2, 1];
pub const NEAR_STEPS: &[i32] = &[2, 1];

/// How a search goes on between whole samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refinement {
    /// Every vector around the best so far, first in halves, then in quarters, measured by the transformed differences.
    Thorough,
    /// Of those at the corners only the one between the better neighbours, measured by the plain differences.
    Quick,
}

pub struct Search<'a> {
    /// Over whole samples it begins with these.
    pub starts: &'a [Vector],
    /// The distances over whole samples that are tried one after the other.
    pub steps: &'a [i32],
    /// Tried as they are before the vectors between whole samples.
    pub exact: &'a [Vector],
    pub refinement: Refinement,
}

#[derive(Clone, Copy)]
enum Measure {
    Samples,
    Transformed,
}

/// The vector with the least differences and `price`, and the plain sum of its differences with the price.
pub fn search<const N: usize>(
    reference: &Plane,
    target: &Square<N>,
    (x, y): (usize, usize),
    way: &Search<'_>,
    price: impl Fn(Vector) -> f32,
) -> (Vector, f32) {
    /// Transformed differences are larger than plain ones, for which the price of a bit was made.
    const TRANSFORMED: f32 = 0.7;
    let is_allowed = |vector: Vector| {
        [(y, vector[0], reference.height), (x, vector[1], reference.width)]
            .into_iter()
            .all(|(origin, part, size)| {
                let start = origin as i32 + (part >> 2);
                start >= -OUTSIDE && start + N as i32 <= size as i32 + OUTSIDE
            })
    };
    let look = |vector: Vector, best: &mut (Vector, f32), measure: Measure| {
        if !is_allowed(vector) {
            return;
        }
        let price = price(vector);
        if price < best.1 {
            let eighths = vector.map(|part| part * 2);
            let predicted: Square<N>;
            let block = if let Some(stored) = reference.stored(x, y, eighths) {
                (stored, reference.stride)
            } else {
                predicted = reference.predict(x, y, eighths);
                (predicted.as_flattened(), N)
            };
            let difference = match measure {
                Measure::Samples => difference_within(target, block, (best.1 - price).ceil() as u32) as f32,
                Measure::Transformed => TRANSFORMED * kernels::satd((target.as_flattened(), N), block, (N, N)) as f32,
            };
            let cost = difference + price;
            if cost < best.1 {
                *best = (vector, cost);
            }
        }
    };
    let around = |step: i32, best: &mut (Vector, f32), measure: Measure| {
        let centre = best.0;
        for [row, column] in AROUND {
            look([centre[0] + row * step, centre[1] + column * step], best, measure);
        }
        best.0 != centre
    };
    let mut best = ([0; 2], f32::MAX);
    for start in way.starts {
        look(start.map(|part| part & !(WHOLE - 1)), &mut best, Measure::Samples);
    }
    for &step in way.steps {
        for _ in 0..MAX_MOVES {
            if !around(step * WHOLE, &mut best, Measure::Samples) {
                break;
            }
        }
    }
    let again = |vector: Vector, measure: Measure| {
        let mut found = (vector, f32::MAX);
        look(vector, &mut found, measure);
        found
    };
    match way.refinement {
        Refinement::Thorough => {
            best = again(best.0, Measure::Transformed);
            for &vector in way.exact {
                look(vector, &mut best, Measure::Transformed);
            }
            for step in FRACTIONS {
                around(step, &mut best, Measure::Transformed);
            }
            again(best.0, Measure::Samples)
        }
        Refinement::Quick => {
            for &vector in way.exact {
                look(vector, &mut best, Measure::Samples);
            }
            for step in FRACTIONS {
                let centre = best.0;
                let costs = BESIDE.map(|[row, column]| {
                    // without a limit, as the costs are compared with each other
                    let found = again([centre[0] + row * step, centre[1] + column * step], Measure::Samples);
                    if found.1 < best.1 {
                        best = found;
                    }
                    found.1
                });
                let side = |before: f32, after: f32| if before < after { -step } else { step };
                let corner = [side(costs[0], costs[1]), side(costs[2], costs[3])];
                look(
                    [centre[0] + corner[0], centre[1] + corner[1]],
                    &mut best,
                    Measure::Samples,
                );
            }
            best
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filtered_planes_hold_what_blocks_are_predicted_from() {
        const SIDE: usize = 2 * MB;
        const HALVES: [[i32; 2]; 3] = [[0, HALF], [HALF, 0], [HALF, HALF]];
        let samples: Vec<u8> = (0..SIDE * SIDE).map(|index| (index * index / 7 % 251) as u8).collect();
        let picture = || Picture::new([&samples, &samples[..MB * MB], &samples[..MB * MB]], SIDE, SIDE);
        let plain = picture();
        for threads in [1, 3] {
            let searched = picture().searched(threads);
            for whole in [-OUTSIDE - 1, 0, 5, SIDE as i32 + OUTSIDE - MB as i32] {
                for half in HALVES {
                    let vector = half.map(|half| whole * 8 + half);
                    assert!(searched.planes[0].stored(0, 0, vector).is_some());
                    let [stored, filtered] =
                        [&searched, &plain].map(|picture| picture.planes[0].predict::<MB>(0, 0, vector));
                    assert_eq!(stored, filtered, "{vector:?} with {threads} threads");
                }
            }
        }
    }
}
