//! Sample adaptive offset (8.7.3): parameter search per coding tree block and the filter itself.

use crate::{
    decoders::common::with_avx2,
    encoders::hevc::engine::{frame::CTB_LOG2, pixel::Pixel},
};

pub const OFF: u8 = 0;
pub const BAND: u8 = 1;
pub const EDGE: u8 = 2;
const BANDS: usize = 32;
const BAND_BITS: u32 = 5;
const EDGE_CLASSES: usize = 4;
pub const CATEGORIES: usize = 4;
/// A block whose squared error is worth fewer bits than this has nothing to gain from offsets.
const ERROR_BITS: f64 = 40.0;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct SaoComp {
    pub ty: u8,
    pub offsets: [i8; 4],
    pub band_pos: u8,
    pub eo_class: u8,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct CtbSao {
    pub merge_left: bool,
    pub merge_up: bool,
    pub comp: [SaoComp; 3],
}

/// One plane region of a coding tree block.
#[derive(Clone, Copy)]
pub struct Region {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

pub fn ctb_region(plane: usize, rx: usize, ry: usize, width: usize, height: usize) -> Region {
    let size = 1usize << CTB_LOG2;
    let (pw, ph, s) = if plane == 0 {
        (width, height, size)
    } else {
        (width / 2, height / 2, size / 2)
    };
    let (x, y) = (rx * s, ry * s);
    Region {
        x,
        y,
        w: s.min(pw - x),
        h: s.min(ph - y),
    }
}

/// Steps to the two neighbours a sample is compared with; the second is the opposite of the first.
const EDGE_STEPS: [(usize, isize); EDGE_CLASSES] = [(0, -1), (1, 0), (1, -1), (1, 1)];
/// The sum of the signs of both differences plus two, for the categories 1 to 4.
const SIGN_SUMS: [u8; CATEGORIES] = [0, 1, 3, 4];
/// Neither a valley nor a peak; also fills rows shorter than a block, so that they count for no category.
const LEVEL_SUM: u8 = 2;
pub const WIDEST: usize = 1 << CTB_LOG2;

/// The part of a region whose samples have both neighbours in the picture.
fn with_neighbours(r: Region, pw: usize, ph: usize, class: u8) -> Region {
    let (up, across) = EDGE_STEPS[usize::from(class)];
    let clip = |start: usize, len: usize, end: usize, margin: usize| {
        let first = start.max(margin);
        (
            first,
            (start + len).min(end.saturating_sub(margin)).saturating_sub(first),
        )
    };
    let (x, w) = clip(r.x, r.w, pw, across.unsigned_abs());
    let (y, h) = clip(r.y, r.h, ph, up);
    Region { x, y, w, h }
}

/// The sums of signs of one row, by the samples before, here and after.
#[inline(always)]
fn sign_sums<S: Pixel>([before, here, after]: [&[S]; 3]) -> [u8; WIDEST] {
    let mut out = [LEVEL_SUM; WIDEST];
    for (((out, &a), &c), &b) in out.iter_mut().zip(before).zip(here).zip(after) {
        *out = LEVEL_SUM + u8::from(c.is_above(a)) + u8::from(c.is_above(b))
            - u8::from(a.is_above(c))
            - u8::from(b.is_above(c));
    }
    out
}

fn band_of<S: Pixel>(sample: S) -> usize {
    (sample.get() >> (S::DEPTH - BAND_BITS)) as usize
}

/// The samples of a region that `comp` changes, row by row: position in the plane and new values.
fn filtered<S: Pixel>(
    deblocked: &[S],
    (pw, ph): (usize, usize),
    r: Region,
    comp: SaoComp,
    mut row: impl FnMut(usize, &[S]),
) {
    let mut out = [S::default(); WIDEST];
    if comp.ty == BAND {
        let mut table = [0_i16; BANDS];
        for (k, &offset) in comp.offsets.iter().enumerate() {
            table[(k + usize::from(comp.band_pos)) & (BANDS - 1)] = i16::from(offset);
        }
        for y in r.y..r.y + r.h {
            let at = y * pw + r.x;
            for (out, &v) in out.iter_mut().zip(&deblocked[at..at + r.w]) {
                *out = v.moved(table[band_of(v)]);
            }
            row(at, &out[..r.w]);
        }
    } else if comp.ty == EDGE {
        let r = with_neighbours(r, pw, ph, comp.eo_class);
        let (up, across) = EDGE_STEPS[usize::from(comp.eo_class)];
        for y in r.y..r.y + r.h {
            let at = y * pw + r.x;
            let part = |y: usize, across: isize| &deblocked[(y * pw + r.x).wrapping_add_signed(across)..][..r.w];
            let sums = sign_sums([part(y - up, across), part(y, 0), part(y + up, -across)]);
            for ((out, &v), &sum) in out.iter_mut().zip(&deblocked[at..at + r.w]).zip(&sums) {
                let mut offset = 0;
                for (&wanted, &value) in SIGN_SUMS.iter().zip(&comp.offsets) {
                    offset += if sum == wanted { i16::from(value) } else { 0 };
                }
                *out = v.moved(offset);
            }
            row(at, &out[..r.w]);
        }
    }
}

/// Applies one component of one block: `dst` holds a copy of `deblocked` and receives the samples that change.
pub fn apply<S: Pixel>(dst: &mut [S], deblocked: &[S], pw: usize, ph: usize, r: Region, comp: SaoComp) {
    filtered(deblocked, (pw, ph), r, comp, |at, samples| {
        dst[at..at + samples.len()].copy_from_slice(samples);
    });
}

fn offset_bits(o: i32, most: i32) -> f64 {
    let a = o.unsigned_abs() as i32;
    if a == most { a as f64 } else { f64::from(a + 1) }
}

/// Best offset in `lo..=hi`; returns it with its cost.
fn best_offset(tally: Tally, (lo, hi): (i32, i32), most: i32, lambda: f64, sign_bit: bool) -> (i32, f64) {
    let mut best = (0, f64::MAX);
    // beyond the mean difference both the error and the bits only grow
    let mean = if tally.count == 0 {
        0
    } else {
        (tally.sum as f64 / tally.count as f64).round() as i32
    };
    for o in mean.min(0).max(lo)..=mean.max(0).min(hi) {
        let bits = offset_bits(o, most) + if sign_bit && o != 0 { 1.0 } else { 0.0 };
        let j = tally.change(o) + lambda * bits;
        if j < best.1 {
            best = (o, j);
        }
    }
    best
}

/// How many samples a category has and the sum of their differences from the source.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Tally {
    pub count: i64,
    pub sum: i64,
}

impl Tally {
    /// Change of the squared error by an offset, when it takes no sample over the ends of the range.
    fn change(self, offset: i32) -> f64 {
        let offset = i64::from(offset);
        (self.count * offset * offset - 2 * offset * self.sum) as f64
    }
}

pub type EdgeTallies = [Tally; CATEGORIES];

/// Of a region that `with_neighbours` made.
fn edge_tallies<S: Pixel>(src: &[S], deblocked: &[S], pw: usize, r: Region, class: u8) -> EdgeTallies {
    let mut tallies = EdgeTallies::default();
    if r.w == 0 {
        return tallies;
    }
    let (up, across) = EDGE_STEPS[usize::from(class)];
    for y in r.y..r.y + r.h {
        let row = |y: usize, across: isize| &deblocked[(y * pw + r.x).wrapping_add_signed(across)..][..r.w];
        let around = [row(y - up, across), row(y, 0), row(y + up, -across)];
        S::add_edges(&src[y * pw + r.x..][..r.w], around, &mut tallies);
    }
    tallies
}

/// Adds a row of up to [`WIDEST`] samples; the three rows of deblocked samples are those before, here and after.
pub fn add_edges<S: Pixel>(source: &[S], around: [&[S]; 3], tallies: &mut EdgeTallies) {
    with_avx2!(add_edges_portable::<S: Pixel>(source: &[S], around: [&[S]; 3], tallies: &mut EdgeTallies));
}

#[inline(always)]
pub fn add_edges_portable<S: Pixel>(source: &[S], around: [&[S]; 3], tallies: &mut EdgeTallies) {
    let sums = sign_sums(around);
    let mut differences = [0_i16; WIDEST];
    for ((to, &source), &v) in differences.iter_mut().zip(source).zip(around[1]) {
        *to = source.small_difference(v);
    }
    for (tally, &wanted) in tallies.iter_mut().zip(&SIGN_SUMS) {
        let (mut count, mut total) = (0_i16, 0_i16);
        for (&found, &difference) in sums.iter().zip(&differences) {
            let mask = -i16::from(found == wanted);
            count -= mask;
            total += difference & mask;
        }
        tally.count += i64::from(count);
        tally.sum += i64::from(total);
    }
}

fn band_tallies<S: Pixel>(src: &[S], deblocked: &[S], pw: usize, r: Region) -> [Tally; BANDS] {
    let mut tallies = [Tally::default(); BANDS];
    for y in r.y..r.y + r.h {
        let range = y * pw + r.x..y * pw + r.x + r.w;
        for (&source, &sample) in src[range.clone()].iter().zip(&deblocked[range]) {
            let tally = &mut tallies[band_of(sample) % BANDS];
            tally.count += 1;
            tally.sum += i64::from(source.get() - sample.get());
        }
    }
    tallies
}

/// All that has to be known about a plane of a block to choose its offsets.
struct Tallies {
    edges: [EdgeTallies; EDGE_CLASSES],
    bands: [Tally; BANDS],
}

impl Tallies {
    fn new<S: Pixel>(src: &[S], deblocked: &[S], (pw, ph): (usize, usize), r: Region) -> Self {
        Self {
            edges: std::array::from_fn(|class| {
                let class = class as u8;
                edge_tallies(src, deblocked, pw, with_neighbours(r, pw, ph, class), class)
            }),
            bands: band_tallies(src, deblocked, pw, r),
        }
    }

    /// The best offsets for the edges of a class, and how they change the cost. A negative change is a gain.
    fn best_edges(&self, class: usize, most: i32, lambda: f64) -> (SaoComp, f64) {
        let mut comp = SaoComp {
            ty: EDGE,
            offsets: [0; 4],
            band_pos: 0,
            eo_class: class as u8,
        };
        let mut total = lambda * 2.0;
        for (index, &tally) in self.edges[class].iter().enumerate() {
            let range = if index < 2 { (0, most) } else { (-most, 0) };
            let (offset, cost) = best_offset(tally, range, most, lambda, false);
            comp.offsets[index] = offset as i8;
            total += cost;
        }
        (comp, total)
    }

    /// The same for bands.
    fn best_bands(&self, most: i32, lambda: f64) -> (SaoComp, f64) {
        let per_band = self
            .bands
            .map(|tally| best_offset(tally, (-most, most), most, lambda, true));
        let mut best = (SaoComp::default(), f64::MAX);
        for first in 0..BANDS {
            let four: [(i32, f64); 4] = std::array::from_fn(|index| per_band[(first + index) % BANDS]);
            let total = lambda * 5.0 + four.iter().map(|(_, cost)| cost).sum::<f64>();
            if total < best.1 {
                let comp = SaoComp {
                    ty: BAND,
                    offsets: four.map(|(offset, _)| offset as i8),
                    band_pos: first as u8,
                    eo_class: 0,
                };
                best = (comp, total);
            }
        }
        best
    }

    /// Change of the squared error by given offsets.
    fn change(&self, comp: SaoComp) -> f64 {
        let offsets = comp.offsets.iter().enumerate();
        let change = |(index, &offset): (usize, &i8)| {
            let tally = match comp.ty {
                BAND => self.bands[(usize::from(comp.band_pos) + index) % BANDS],
                EDGE => self.edges[usize::from(comp.eo_class)][index],
                _ => Tally::default(),
            };
            tally.change(i32::from(offset))
        };
        offsets.map(change).sum()
    }
}

/// The best offsets for planes that share the kind and the class, with the change of the cost.
fn best_of<const PLANES: usize>(planes: [&Tallies; PLANES], most: i32, lambda: f64) -> ([SaoComp; PLANES], f64) {
    const KIND_BITS: f64 = 2.0;
    let mut best = ([SaoComp::default(); PLANES], lambda);
    for class in 0..=EDGE_CLASSES {
        let found = planes.map(|tallies| {
            if class < EDGE_CLASSES {
                tallies.best_edges(class, most, lambda)
            } else {
                tallies.best_bands(most, lambda)
            }
        });
        let cost = found.iter().map(|(_, cost)| cost).sum::<f64>() + KIND_BITS * lambda;
        if cost < best.1 {
            best = (found.map(|(comp, _)| comp), cost);
        }
    }
    best
}

/// Picks the parameters of every coding tree block of a deblocked picture.
pub fn choose<S: Pixel>(
    src: &[Vec<S>; 3],
    deblocked: &[Vec<S>; 3],
    width: usize,
    height: usize,
    lambda_of: impl Fn(usize, usize) -> f64,
) -> Vec<CtbSao> {
    let size = 1usize << CTB_LOG2;
    let (cols, rows) = (width.div_ceil(size), height.div_ceil(size));
    let mut out: Vec<CtbSao> = Vec::with_capacity(cols * rows);
    let dims = [(width, height), (width / 2, height / 2), (width / 2, height / 2)];
    for (ry, rx) in (0..rows).flat_map(|ry| (0..cols).map(move |rx| (ry, rx))) {
        let lambda = lambda_of(rx, ry);
        let regions: [Region; 3] = std::array::from_fn(|plane| ctb_region(plane, rx, ry, width, height));
        let is_whole = regions[0].w == size && regions[0].h == size;
        let has_much_error = |planes: std::ops::Range<usize>| {
            let error = |plane: usize| {
                let (stride, r) = (dims[plane].0, regions[plane]);
                let at = r.y * stride + r.x;
                let [one, other] = [&src[plane], &deblocked[plane]].map(|samples| (&samples[at..], stride));
                f64::from(S::squared_error(one, other, (r.w, r.h)))
            };
            !is_whole || planes.map(error).sum::<f64>() > lambda * ERROR_BITS
        };
        let tallies = |plane: usize| Tallies::new(&src[plane], &deblocked[plane], dims[plane], regions[plane]);
        let luma = has_much_error(0..1).then(|| tallies(0));
        let chroma = has_much_error(1..3).then(|| [tallies(1), tallies(2)]);
        let mut fresh = CtbSao::default();
        let mut cost = lambda * (f64::from(u8::from(rx > 0)) + f64::from(u8::from(ry > 0)));
        let (comp, change) = luma.as_ref().map_or(([SaoComp::default()], lambda), |luma| {
            best_of([luma], S::MAX_OFFSET, lambda)
        });
        [fresh.comp[0]] = comp;
        cost += change;
        let (comp, change) = chroma.as_ref().map_or(([SaoComp::default(); 2], lambda), |[cb, cr]| {
            best_of([cb, cr], S::MAX_OFFSET, lambda)
        });
        [fresh.comp[1], fresh.comp[2]] = comp;
        cost += change;

        let planes = [
            luma.as_ref(),
            chroma.as_ref().map(|[cb, _]| cb),
            chroma.as_ref().map(|[_, cr]| cr),
        ];
        let merged_cost = |neighbour: &CtbSao, flags: f64| -> f64 {
            let changes = planes.iter().zip(neighbour.comp).map(|(tallies, comp)| match tallies {
                Some(tallies) => tallies.change(comp),
                // a plane that is good as it is would only become worse
                None if comp.ty == OFF => 0.0,
                None => f64::INFINITY,
            });
            lambda * flags + changes.sum::<f64>()
        };
        let mut best = (cost, fresh);
        if rx > 0 {
            let left = out[ry * cols + rx - 1];
            let cost = merged_cost(&left, 1.0);
            if cost < best.0 {
                let chosen = CtbSao {
                    merge_left: true,
                    merge_up: false,
                    ..left
                };
                best = (cost, chosen);
            }
        }
        if ry > 0 {
            let up = out[(ry - 1) * cols + rx];
            let cost = merged_cost(&up, 1.0 + f64::from(u8::from(rx > 0)));
            if cost < best.0 {
                let chosen = CtbSao {
                    merge_up: true,
                    merge_left: false,
                    ..up
                };
                best = (cost, chosen);
            }
        }
        out.push(best.1);
    }
    out
}

pub fn apply_picture<S: Pixel>(
    rec: &mut [Vec<S>; 3],
    deblocked: &[Vec<S>; 3],
    params: &[CtbSao],
    width: usize,
    height: usize,
) {
    let size = 1usize << CTB_LOG2;
    let cols = width.div_ceil(size);
    for (i, p) in params.iter().enumerate() {
        let (rx, ry) = (i % cols, i / cols);
        for plane in 0..3 {
            let (pw, ph) = if plane == 0 {
                (width, height)
            } else {
                (width / 2, height / 2)
            };
            apply(
                &mut rec[plane],
                &deblocked[plane],
                pw,
                ph,
                ctb_region(plane, rx, ry, width, height),
                p.comp[plane],
            );
        }
    }
}
