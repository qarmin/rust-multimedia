//! The deblocking filter (section 7.14 of the specification). All edges of one direction are independent of each other, and a line of samples
//! across an edge is filtered in at most two ways, whatever the level, so one look at every edge tells the error of all levels.

use super::{
    grid::{Grid, SUPERBLOCK},
    picture::Plane,
    pixel::Pixel,
    shape::Shape,
};
use crate::encoders::common::share;

pub const LEVELS: usize = 64;
const UNIT: usize = 4;
/// Samples on each side of an edge that the longest filter reads.
const REACH: usize = 7;
/// Levels for each step of the difference that counts as sharp.
const LEVELS_PER_SHARPNESS: i32 = 16;
/// Differences from the edge up to which samples are flat.
const FLAT: i32 = 1;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct LfLevels {
    /// Vertical and horizontal edges of luma.
    pub luma: [u8; 2],
    pub u: u8,
    pub v: u8,
}

impl LfLevels {
    pub fn is_off(self) -> bool {
        self.luma == [0, 0]
    }
}

/// Which way the edges run.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Vertical,
    Horizontal,
}

/// Samples on each side that the filter of an edge may read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Length {
    Two = 2,
    Three = 3,
    Four = 4,
    Seven = 7,
}

/// An edge between two transforms that is four samples long.
#[derive(Clone, Copy)]
struct Edge {
    /// Of the first sample behind the edge.
    place: usize,
    length: Length,
}

/// The edges of a row of superblocks.
struct Band {
    edges: Vec<Edge>,
    /// How many of them come first that lie on the border to the row above, whose samples they change too.
    on_border: usize,
}

/// The edges of one direction in a plane.
pub struct Edges {
    bands: Vec<Band>,
    /// Samples of a plane in a band.
    band_size: usize,
    /// Distances of samples across and along an edge.
    across: usize,
    along: usize,
    threads: usize,
}

impl Edges {
    /// `size` is that of the visible picture.
    pub fn new<S: Pixel>(
        grid: &Grid,
        plane: &Plane<S>,
        is_chroma: bool,
        direction: Direction,
        (size, threads): ((usize, usize), usize),
    ) -> Self {
        let shift = usize::from(is_chroma);
        let columns = grid.columns.min(size.0.div_ceil(UNIT)).div_ceil(1 << shift);
        let rows = grid.rows.min(size.1.div_ceil(UNIT)).div_ceil(1 << shift);
        let band_rows = SUPERBLOCK >> shift;
        let side = |x: usize, y: usize| {
            let cell = grid.at(x << shift, y << shift);
            let shape: Shape = if is_chroma { cell.shape.chroma() } else { cell.transform };
            match direction {
                Direction::Vertical => shape.width(),
                Direction::Horizontal => shape.height(),
            }
        };
        let edge_at = |(x, y): (usize, usize)| {
            let (position, before) = match direction {
                Direction::Vertical => (x, (x.wrapping_sub(1), y)),
                Direction::Horizontal => (y, (x, y.wrapping_sub(1))),
            };
            let own = side(x, y);
            if position == 0 || !(position * UNIT).is_multiple_of(own) {
                return None;
            }
            let length = match (own.min(side(before.0, before.1)), is_chroma) {
                (4, _) => Length::Two,
                (_, true) => Length::Three,
                (8, _) => Length::Four,
                _ => Length::Seven,
            };
            Some(Edge {
                place: (y * plane.w + x) * UNIT,
                length,
            })
        };
        let band = |first: usize| {
            let row = |y: usize| (0..columns).map(move |x| (x, y)).filter_map(edge_at);
            let mut edges: Vec<Edge> = row(first).collect();
            let on_border = match direction {
                Direction::Vertical => 0,
                Direction::Horizontal => edges.len(),
            };
            edges.extend((first + 1..rows.min(first + band_rows)).flat_map(row));
            Band { edges, on_border }
        };
        let (across, along) = match direction {
            Direction::Vertical => (1, plane.w),
            Direction::Horizontal => (plane.w, 1),
        };
        Self {
            bands: share::map((0..rows).step_by(band_rows).collect(), threads, band),
            band_size: band_rows * UNIT * plane.w,
            across,
            along,
            threads,
        }
    }

    /// Every line of samples across some edges, by the place of the first sample behind the edge.
    fn lines(&self, edges: &[Edge]) -> impl Iterator<Item = (usize, Length)> {
        let along = self.along;
        edges
            .iter()
            .flat_map(move |edge| (0..UNIT).map(move |index| (edge.place + index * along, edge.length)))
    }

    /// What every level adds to the squared error against the source, of every so many-th line of samples across the edges.
    pub fn errors<S: Pixel>(&self, plane: &Plane<S>, source: &Plane<S>, distance: usize) -> [i64; LEVELS] {
        let steps = share::map(self.bands.iter().collect(), self.threads, |band| {
            self.steps_of_errors(&band.edges, plane, source, distance)
        });
        let mut sum = 0;
        std::array::from_fn(|level| {
            sum += steps.iter().map(|steps| steps[level]).sum::<i64>();
            sum
        })
    }

    /// What every level adds to the squared error of the level below it.
    fn steps_of_errors<S: Pixel>(
        &self,
        edges: &[Edge],
        plane: &Plane<S>,
        source: &Plane<S>,
        distance: usize,
    ) -> [i64; LEVELS] {
        let mut steps = [0; LEVELS];
        for (place, length) in self.lines(edges).step_by(distance) {
            let line = Line::new(&plane.data, place, self.across, length);
            let least = line.least_level(S::MORE_BITS);
            if least >= LEVELS {
                continue;
            }
            let original = Line::new(&source.data, place, self.across, length);
            let mut before = 0;
            for (level, is_sharp) in [(least, true), (least.max(line.sharp_below(S::MORE_BITS)), false)] {
                if level < LEVELS && (!is_sharp || level < line.sharp_below(S::MORE_BITS)) {
                    let error = line.filtered(is_sharp, S::MORE_BITS).error_against(&original, &line);
                    steps[level] += error - before;
                    before = error;
                }
            }
        }
        steps
    }

    pub fn filter<S: Pixel>(&self, plane: &mut Plane<S>, level: u8) {
        if level == 0 {
            return;
        }
        let level = usize::from(level);
        let parts = (0..).zip(plane.data.chunks_mut(self.band_size)).zip(&self.bands);
        share::map(parts.collect(), self.threads, |((index, samples), band)| {
            let inside = &band.edges[band.on_border..];
            self.filter_edges(inside, samples, index * self.band_size, level);
        });
        for band in &self.bands {
            self.filter_edges(&band.edges[..band.on_border], &mut plane.data, 0, level);
        }
    }

    /// Filters edges in a part of the samples that begins at `start`.
    fn filter_edges<S: Pixel>(&self, edges: &[Edge], samples: &mut [S], start: usize, level: usize) {
        for (place, length) in self.lines(edges) {
            let place = place - start;
            let line = Line::new(samples, place, self.across, length);
            if level >= line.least_level(S::MORE_BITS) {
                let is_sharp = level < line.sharp_below(S::MORE_BITS);
                line.filtered(is_sharp, S::MORE_BITS).put(samples, place, self.across);
            }
        }
    }
}

/// A difference in steps of samples of 8 bits, rounded up.
#[inline]
const fn steps_up(difference: i32, more_bits: u32) -> i32 {
    (difference + (1 << more_bits) - 1) >> more_bits
}

/// Samples across an edge, which lies in the middle.
#[derive(Clone, Copy)]
struct Line {
    samples: [i32; 2 * REACH],
    length: Length,
    /// Samples on each side that were changed.
    changed: usize,
}

impl Line {
    #[inline]
    fn new<S: Pixel>(data: &[S], place: usize, step: usize, length: Length) -> Self {
        let mut samples = [0; 2 * REACH];
        let reach = length as usize;
        let from = data[place - reach * step..].iter().step_by(step);
        for (to, &sample) in samples[REACH - reach..REACH + reach].iter_mut().zip(from) {
            *to = sample.get();
        }
        Self {
            samples,
            length,
            changed: 0,
        }
    }

    /// The samples before and behind the edge at a distance from it.
    #[inline]
    const fn pair(&self, distance: usize) -> [i32; 2] {
        [self.samples[REACH - 1 - distance], self.samples[REACH + distance]]
    }

    /// The largest difference of samples at two distances.
    #[inline]
    fn difference(&self, near: usize, far: usize) -> i32 {
        let ([a, b], [c, d]) = (self.pair(near), self.pair(far));
        (a - c).abs().max((b - d).abs())
    }

    /// The lowest level that filters the line: its limit for neighbours is the level itself, that for the edge three times the level and four.
    #[inline]
    fn least_level(&self, more_bits: u32) -> usize {
        let last = (self.length as usize).min(Length::Four as usize);
        let neighbours = (1..last).map(|far| self.difference(far - 1, far)).max().unwrap_or(0);
        let ([a, b], [c, d]) = (self.pair(0), self.pair(1));
        let edge = steps_up((a - b).abs() * 2 + (c - d).abs() / 2, more_bits);
        steps_up(neighbours, more_bits).max((edge - 4 + 2) / 3).max(1) as usize
    }

    /// Levels below this one take the line for a sharp one, whose outer samples stay.
    #[inline]
    fn sharp_below(&self, more_bits: u32) -> usize {
        (steps_up(self.difference(0, 1), more_bits) * LEVELS_PER_SHARPNESS) as usize
    }

    #[inline]
    fn is_flat(&self, distances: std::ops::RangeInclusive<usize>, more_bits: u32) -> bool {
        distances.map(|far| self.difference(0, far)).max() <= Some(FLAT << more_bits)
    }

    #[inline]
    fn filtered(&self, is_sharp: bool, more_bits: u32) -> Self {
        match self.length {
            Length::Three if self.is_flat(1..=2, more_bits) => self.smooth::<2, 1, 3>(),
            Length::Four if self.is_flat(1..=3, more_bits) => self.smooth::<3, 0, 3>(),
            Length::Seven if self.is_flat(1..=3, more_bits) => {
                if self.is_flat(4..=6, more_bits) {
                    self.smooth::<6, 1, 4>()
                } else {
                    self.smooth::<3, 0, 3>()
                }
            }
            _ => self.narrow(is_sharp, more_bits),
        }
    }

    fn narrow(&self, is_sharp: bool, more_bits: u32) -> Self {
        let clamp = |value: i32| value.clamp(-128 << more_bits, (128 << more_bits) - 1);
        let highest = (256 << more_bits) - 1;
        let ([p0, q0], [p1, q1]) = (self.pair(0), self.pair(1));
        let outer = if is_sharp { clamp(p1 - q1) } else { 0 };
        let change = clamp(outer + 3 * (q0 - p0));
        let (behind, before) = (clamp(change + 4) >> 3, clamp(change + 3) >> 3);
        let mut out = *self;
        out.samples[REACH] = (q0 - behind).clamp(0, highest);
        out.samples[REACH - 1] = (p0 + before).clamp(0, highest);
        out.changed = 1;
        if !is_sharp {
            let change = (behind + 1) >> 1;
            out.samples[REACH + 1] = (q1 - change).clamp(0, highest);
            out.samples[REACH - 2] = (p1 + change).clamp(0, highest);
            out.changed = 2;
        }
        out
    }

    /// The mean of the samples up to `N` away, those up to `DOUBLE` away counted twice, for `N` samples on each side.
    fn smooth<const N: usize, const DOUBLE: usize, const SHIFT: u32>(&self) -> Self {
        // beyond the outermost sample all are like that one
        let at = |position: usize| self.samples[position.clamp(REACH - 1, REACH + 2 * N) - N];
        let mut out = *self;
        for position in REACH - N..REACH + N {
            // positions are higher by `N` here
            let near = position..=position + 2 * N;
            let twice = position + N - DOUBLE..=position + N + DOUBLE;
            let sum: i32 = near.map(at).sum::<i32>() + twice.map(at).sum::<i32>();
            out.samples[position] = (sum + (1 << (SHIFT - 1))) >> SHIFT;
        }
        out.changed = N;
        out
    }

    /// How much more squared error this line has than the one it was before.
    fn error_against(&self, original: &Self, before: &Self) -> i64 {
        let of = |line: &Self| -> i32 {
            let samples = line.samples.iter().zip(&original.samples);
            samples.map(|(a, b)| (a - b).pow(2)).sum()
        };
        i64::from(of(self) - of(before))
    }

    fn put<S: Pixel>(&self, data: &mut [S], place: usize, step: usize) {
        for index in REACH - self.changed..REACH + self.changed {
            data[place + index * step - REACH * step] = S::cut(self.samples[index]);
        }
    }
}
