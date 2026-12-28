//! Search for the motion of a block.

use crate::encoders::hevc::engine::{
    frame::Frame,
    inter::{Mv, Pu},
    pixel::Pixel,
};

/// Longest vector in whole samples, far more than anything moves within a group of pictures.
const LONGEST_VECTOR: i32 = 1024;
const FAR_ROUNDS: usize = 4;
/// A block that differs by less than this for each sample, in steps of 8 bits, has found its motion.
const FAR_COST: f64 = 6.0;
const FAR_STEPS: [i32; 6] = [1, 2, 4, 8, 16, 32];
const STEPS: [i32; 4] = [8, 4, 2, 1];
const MAX_MOVES: usize = 32;
/// The first directions share a row or a column with the middle; most steps look only at those.
const CROSS: usize = 4;
const DIRECTIONS: [(i32, i32); 8] = [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, -1), (-1, 1), (1, 1)];
const SPARSE_HEIGHT: usize = 16;
const REF_MARGIN: i32 = 16;

/// What a motion search looks for: the list, where to start, the predictor the vector is coded against and what the prediction is averaged with.
#[derive(Clone, Copy)]
pub struct Search<'a, S> {
    pub list: usize,
    pub starts: &'a [Mv],
    pub mvp: Mv,
    pub other: Option<&'a [S]>,
    /// Whether motion that no start is near to is looked for.
    pub looks_far: bool,
    /// Whether nothing is known from a block around this one.
    pub is_new: bool,
}

pub fn mvd_bits(d: Mv) -> f64 {
    let bits = |value: i32| match value.unsigned_abs() {
        0 => 1,
        magnitude => 3 + 2 * magnitude.ilog2(),
    };
    f64::from(bits(d[0]) + bits(d[1]))
}

impl<S: Pixel> Frame<'_, S> {
    fn mv_in_range(&self, pu: Pu, mv: Mv) -> bool {
        let (px, py) = (pu.x as i32 + (mv[0] >> 2), pu.y as i32 + (mv[1] >> 2));
        px >= -(pu.w as i32) - REF_MARGIN
            && py >= -(pu.h as i32) - REF_MARGIN
            && px <= self.width as i32 + REF_MARGIN
            && py <= self.height as i32 + REF_MARGIN
            && mv.iter().all(|part| (part >> 2).abs() <= LONGEST_VECTOR)
    }

    /// Searches around the given start vectors in one list; returns the best vector in quarter samples and its cost in SAD units.
    pub fn motion_search(&self, pu: Pu, spec: &Search<S>) -> (Mv, f64) {
        let Pu { x, y, w, h } = pu;
        let weight = self.lambda.sqrt();
        let plane = self.ref_plane(spec.list, 0);
        let source = (&self.src[0][y * self.width + x..], self.width);
        let price = |mv: Mv| weight * mvd_bits([mv[0] - spec.mvp[0], mv[1] - spec.mvp[1]]);
        // every second row tells enough for whole samples
        let every = if h >= SPARSE_HEIGHT { 2 } else { 1 };
        let rows = (source.0, source.1 * every);
        let whole = if spec.other.is_none() {
            let look = |mv: Mv, best: &mut (Mv, f64)| {
                self.mv_in_range(pu, mv) && {
                    let samples = plane.at(x as i32 + (mv[0] >> 2), y as i32 + (mv[1] >> 2));
                    let difference =
                        S::difference(rows, (samples, plane.stride * every), (w, h / every)) * every as u32;
                    let cost = f64::from(difference) + price(mv);
                    let is_better = cost < best.1;
                    if is_better {
                        *best = (mv, cost);
                    }
                    is_better
                }
            };
            whole_vector(spec, (w * h) as f64, look)
        } else {
            spec.starts[0]
        };
        let mut best = (whole, f64::MAX);
        let look = |mv: Mv, best: &mut (Mv, f64)| {
            if !self.mv_in_range(pu, mv) {
                return;
            }
            let (one, other) = plane.near_quarter(x as i32, y as i32, mv);
            let one = (one, plane.stride);
            let difference = if other.is_none() && spec.other.is_none() {
                S::difference(source, one, (w, h))
            } else {
                let other = other.map(|samples| (samples, plane.stride));
                let blocks = [Some(one), other, spec.other.map(|samples| (samples, w))];
                S::difference_to_mean(source, blocks, (w, h))
            };
            let cost = f64::from(difference) + price(mv);
            if cost < best.1 {
                *best = (mv, cost);
            }
        };
        look(whole, &mut best);
        if spec.other.is_none() {
            for (index, start) in spec.starts.iter().enumerate() {
                if *start != whole && !spec.starts[..index].contains(start) {
                    look(*start, &mut best);
                }
            }
        }
        for step in [2, 1] {
            let centre = best.0;
            let mut costs = [f64::MAX; CROSS];
            for (cost, (dx, dy)) in costs.iter_mut().zip(DIRECTIONS) {
                let mut found = (centre, f64::MAX);
                look([centre[0] + dx * step, centre[1] + dy * step], &mut found);
                *cost = found.1;
                if found.1 < best.1 {
                    best = found;
                }
            }
            // of the four corners the one between the better sides
            let [left, right, up, down] = costs;
            let towards = |before: f64, after: f64| if after < before { step } else { -step };
            look(
                [centre[0] + towards(left, right), centre[1] + towards(up, down)],
                &mut best,
            );
        }
        best
    }
}

/// The best vector without a fraction.
fn whole_vector<S: Pixel>(spec: &Search<S>, area: f64, look: impl Fn(Mv, &mut (Mv, f64)) -> bool) -> Mv {
    let mut best = ([0, 0], f64::MAX);
    let mut starts: Vec<Mv> = Vec::with_capacity(spec.starts.len() + 1);
    for start in spec.starts.iter().chain(std::iter::once(&[0, 0])) {
        let start = start.map(|part| (part + 2) >> 2 << 2);
        if !starts.contains(&start) {
            look(start, &mut best);
            starts.push(start);
        }
    }
    if spec.looks_far && best.1 > FAR_COST * S::STEP * area {
        // far away in all directions, for motion that nothing around knows of
        for _ in 0..FAR_ROUNDS {
            let centre = best.0;
            for step in FAR_STEPS {
                for (dx, dy) in DIRECTIONS {
                    look([centre[0] + dx * step * 4, centre[1] + dy * step * 4], &mut best);
                }
            }
            if best.0 == centre {
                break;
            }
        }
    }
    // smaller blocks and parts start from what was found for the block they are in
    let steps = if spec.is_new {
        &STEPS[..]
    } else {
        &STEPS[STEPS.len() - 1..]
    };
    for &step in steps {
        let mut from = None;
        for _ in 0..MAX_MOVES {
            let centre = best.0;
            for (index, (dx, dy)) in DIRECTIONS.into_iter().take(CROSS).enumerate() {
                // where it came from was looked at already
                if from != Some(index ^ 1) && look([centre[0] + dx * step * 4, centre[1] + dy * step * 4], &mut best) {
                    from = Some(index);
                }
            }
            if best.0 == centre {
                break;
            }
        }
    }
    best.0
}
