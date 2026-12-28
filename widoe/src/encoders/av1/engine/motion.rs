//! Prediction from other pictures (section 7.11.3 of the specification).

#![allow(
    clippy::inline_always,
    clippy::allow_attributes,
    reason = "only code that is inlined into a function with target features is compiled for them"
)]

use super::{
    picture::{Reference, ReferencePlane},
    pixel::Pixel,
    tables::MC_FILTERS,
};

/// A distance in eighths of a sample.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Vector {
    pub y: i32,
    pub x: i32,
}

impl Vector {
    pub fn plus(self, y: i32, x: i32) -> Self {
        Self {
            y: self.y + y,
            x: self.x + x,
        }
    }

    pub fn minus(self, other: Self) -> Self {
        self.plus(-other.y, -other.x)
    }
}

/// Side of the arrays that predictions are made in.
pub const SIDE: usize = 64;
const TAPS: usize = 8;
/// Taps before the sample itself.
const LEAD: usize = 3;
/// Bits that are kept between the passes and in predictions that are averaged.
const EXTRA_BITS: u32 = 4;
const FILTER_BITS: u32 = 6;
/// Filters for sides of up to four samples stand behind the three others.
const SHORT_FILTERS: usize = 3;
/// How far outside of the picture a block may lie: farther out all samples are the same.
const OUTSIDE: i32 = 8;

/// Samples of a block, or with `EXTRA_BITS` more each when it is one of two predictions.
pub type Samples = [i16; SIDE * SIDE];

type Taps = [i16; TAPS];
/// Rows between the two passes of a filter.
type Between = [Line; SIDE + TAPS];

/// The prediction of a block, with the room that making it takes, so that nothing has to be cleared for every block.
pub struct Prediction<S> {
    pub samples: [S; SIDE * SIDE],
    halves: [Samples; 2],
    between: Between,
}

impl<S: Pixel> Default for Prediction<S> {
    fn default() -> Self {
        Self {
            samples: [S::default(); SIDE * SIDE],
            halves: [[0; SIDE * SIDE]; 2],
            between: [[0; LANES]; SIDE + TAPS],
        }
    }
}

impl<S: Pixel> Prediction<S> {
    /// The samples with the distance of their rows.
    pub const fn block(&self) -> (&[S], usize) {
        (&self.samples, SIDE)
    }

    /// One of two predictions, for `average`.
    pub fn half(&mut self, plane: &ReferencePlane<S>, area: Area, vector: Vector, out: &mut Samples) {
        filtered(plane, area, vector, (0, false, true), &mut self.between, out);
    }
}

fn taps(filter: u8, side: usize, fraction: i32) -> Option<Taps> {
    let fraction = usize::try_from(fraction).ok()?.checked_sub(1)?;
    let filter = usize::from(filter);
    let filter = if side > 4 { filter } else { SHORT_FILTERS + (filter & 1) };
    Some(MC_FILTERS[filter][fraction].map(i16::from))
}

struct Pass {
    columns: Option<Taps>,
    rows: Option<Taps>,
    is_averaged: bool,
}

/// Samples that are filtered at once. Narrower blocks get some more beside them.
const LANES: usize = 16;
type Line = [i16; LANES];

/// Where filtered samples go, in rows of `SIDE`.
trait Target {
    fn put(&mut self, x: usize, y: usize, line: Line);
}

impl Target for Samples {
    #[inline(always)]
    fn put(&mut self, x: usize, y: usize, line: Line) {
        self[y * SIDE + x..][..LANES].copy_from_slice(&line);
    }
}

impl<S: Pixel> Target for [S; SIDE * SIDE] {
    #[inline(always)]
    fn put(&mut self, x: usize, y: usize, line: Line) {
        self[y * SIDE + x..][..LANES].copy_from_slice(&line.map(|value| S::clipped(value.into())));
    }
}

/// The two directions of the filter, whose taps are prepared once for a block.
trait Filters<S>: Copy {
    type Across: Copy;
    type Down: Copy;

    fn taps_across(self, taps: &Taps) -> Self::Across;
    fn taps_down(self, taps: &Taps) -> Self::Down;
    /// A row of samples from those of the rows around it, with the number that is added before the sum is cut.
    fn down(self, lines: &[Line; TAPS], taps: Self::Down, rounding: i32, shift: u32) -> Line;
    /// A row of samples, with `EXTRA_BITS` more, from those beside them.
    fn across(self, line: &[S; LANES + TAPS], taps: Self::Across) -> Line;
}

#[derive(Clone, Copy)]
struct Portable;

impl<S: Pixel> Filters<S> for Portable {
    type Across = Taps;
    type Down = Taps;

    fn taps_across(self, taps: &Taps) -> Taps {
        *taps
    }

    fn taps_down(self, taps: &Taps) -> Taps {
        *taps
    }

    #[inline(always)]
    fn down(self, lines: &[Line; TAPS], taps: Taps, rounding: i32, shift: u32) -> Line {
        let mut sum = [rounding; LANES];
        for (line, factor) in lines.iter().zip(taps) {
            for (sum, &value) in sum.iter_mut().zip(line) {
                *sum += i32::from(value) * i32::from(factor);
            }
        }
        sum.map(|sum| (sum >> shift) as i16)
    }

    #[inline(always)]
    fn across(self, line: &[S; LANES + TAPS], taps: Taps) -> Line {
        let mut sum = [2; LANES];
        for (tap, factor) in taps.into_iter().enumerate() {
            for (sum, &sample) in sum.iter_mut().zip(&line[tap..]) {
                *sum += sample.get() * i32::from(factor);
            }
        }
        sum.map(|sum| (sum >> (FILTER_BITS - EXTRA_BITS)) as i16)
    }
}

#[cfg(target_arch = "x86_64")]
pub use avx2::Filtered;

/// Samples that can be filtered.
#[cfg(not(target_arch = "x86_64"))]
pub trait Filtered {}

#[cfg(not(target_arch = "x86_64"))]
impl<S> Filtered for S {}

#[cfg(target_arch = "x86_64")]
mod avx2 {
    use std::arch::x86_64::{
        __m256i, _mm_cvtsi32_si128, _mm_loadu_si128, _mm_unpackhi_epi8, _mm_unpacklo_epi8, _mm256_add_epi16,
        _mm256_add_epi32, _mm256_loadu_si256, _mm256_madd_epi16, _mm256_maddubs_epi16, _mm256_packs_epi32,
        _mm256_set_m128i, _mm256_set1_epi16, _mm256_set1_epi32, _mm256_sra_epi32, _mm256_srai_epi16, _mm256_srai_epi32,
        _mm256_storeu_si256, _mm256_unpackhi_epi16, _mm256_unpacklo_epi16,
    };

    use super::{EXTRA_BITS, FILTER_BITS, Filters, LANES, Line, TAPS, Taps};

    /// Made only where the processor has AVX2. The taps are used in this many pairs, from the outermost ones that are not zero on.
    #[derive(Clone, Copy)]
    pub struct Avx2<const PAIRS: usize>(());

    impl<const PAIRS: usize> Avx2<PAIRS> {
        /// Taps on each side that are left out.
        const UNUSED: usize = TAPS / 2 - PAIRS;

        pub fn new(all: [Option<&Taps>; 2]) -> Option<Self> {
            let is_unused = |taps: &Taps| {
                taps[..Self::UNUSED]
                    .iter()
                    .chain(&taps[TAPS - Self::UNUSED..])
                    .all(|&tap| tap == 0)
            };
            (is_x86_feature_detected!("avx2") && all.into_iter().flatten().all(is_unused)).then_some(Self(()))
        }

        fn pairs(taps: &Taps) -> [[i16; 2]; PAIRS] {
            std::array::from_fn(|index| [0, 1].map(|side| taps[Self::UNUSED + 2 * index + side]))
        }

        #[inline]
        #[target_feature(enable = "avx2")]
        fn across(line: &[u8; LANES + TAPS], taps: [__m256i; PAIRS]) -> Line {
            const SHIFT: i32 = (FILTER_BITS - EXTRA_BITS) as i32;
            let mut sum = _mm256_set1_epi16(1 << (SHIFT - 1));
            for (index, factors) in taps.into_iter().enumerate() {
                let load = |place: usize| {
                    let samples: &[u8; LANES] = line[place..].first_chunk().expect("a line is longer by all taps");
                    // SAFETY: the array has the size of the register
                    unsafe { _mm_loadu_si128(samples.as_ptr().cast()) }
                };
                let first = Self::UNUSED + 2 * index;
                let (a, b) = (load(first), load(first + 1));
                let pairs = _mm256_set_m128i(_mm_unpackhi_epi8(a, b), _mm_unpacklo_epi8(a, b));
                sum = _mm256_add_epi16(sum, _mm256_maddubs_epi16(pairs, factors));
            }
            store(_mm256_srai_epi16::<SHIFT>(sum))
        }

        /// The same for samples of more than 8 bits, whose sums need 32 bits.
        #[inline]
        #[target_feature(enable = "avx2")]
        fn across_deep(line: &[u16; LANES + TAPS], taps: [__m256i; PAIRS]) -> Line {
            const SHIFT: i32 = (FILTER_BITS - EXTRA_BITS) as i32;
            let rounding = _mm256_set1_epi32(1 << (SHIFT - 1));
            let (mut low, mut high) = (rounding, rounding);
            for (index, factors) in taps.into_iter().enumerate() {
                let load = |place: usize| {
                    let samples: &[u16; LANES] = line[place..].first_chunk().expect("a line is longer by all taps");
                    // SAFETY: the array has the size of the register
                    unsafe { _mm256_loadu_si256(samples.as_ptr().cast()) }
                };
                let first = Self::UNUSED + 2 * index;
                let (a, b) = (load(first), load(first + 1));
                low = _mm256_add_epi32(low, _mm256_madd_epi16(_mm256_unpacklo_epi16(a, b), factors));
                high = _mm256_add_epi32(high, _mm256_madd_epi16(_mm256_unpackhi_epi16(a, b), factors));
            }
            store(_mm256_packs_epi32(
                _mm256_srai_epi32::<SHIFT>(low),
                _mm256_srai_epi32::<SHIFT>(high),
            ))
        }

        #[inline(always)]
        fn words(taps: &Taps) -> [__m256i; PAIRS] {
            let words = Self::pairs(taps).map(|[a, b]| i32::from(a) & 0xffff | i32::from(b) << 16);
            // SAFETY: a value of this type, which every caller has, tells that the processor has it
            words.map(|pair| unsafe { _mm256_set1_epi32(pair) })
        }

        #[inline]
        #[target_feature(enable = "avx2")]
        fn down(lines: &[Line; TAPS], taps: [__m256i; PAIRS], rounding: i32, shift: u32) -> Line {
            let rounding = _mm256_set1_epi32(rounding);
            let (mut low, mut high) = (rounding, rounding);
            for (index, factors) in taps.into_iter().enumerate() {
                let first = Self::UNUSED + 2 * index;
                let (a, b) = (load(&lines[first]), load(&lines[first + 1]));
                low = _mm256_add_epi32(low, _mm256_madd_epi16(_mm256_unpacklo_epi16(a, b), factors));
                high = _mm256_add_epi32(high, _mm256_madd_epi16(_mm256_unpackhi_epi16(a, b), factors));
            }
            let shift = _mm_cvtsi32_si128(shift as i32);
            store(_mm256_packs_epi32(
                _mm256_sra_epi32(low, shift),
                _mm256_sra_epi32(high, shift),
            ))
        }
    }

    /// Samples that a row of can be filtered with AVX2.
    pub trait Filtered: Sized {
        fn taps_across<const PAIRS: usize>(taps: &Taps) -> [__m256i; PAIRS];
        fn across<const PAIRS: usize>(
            filters: Avx2<PAIRS>,
            line: &[Self; LANES + TAPS],
            taps: [__m256i; PAIRS],
        ) -> Line;
    }

    impl Filtered for u8 {
        #[inline(always)]
        fn taps_across<const PAIRS: usize>(taps: &Taps) -> [__m256i; PAIRS] {
            // the taps are below 64, so they fit into a byte and two products into 16 bits
            let bytes = Avx2::<PAIRS>::pairs(taps).map(|pair| i16::from_le_bytes(pair.map(|tap| tap as Self)));
            // SAFETY: only the filters below call it, whose type tells that the processor has it
            bytes.map(|pair| unsafe { _mm256_set1_epi16(pair) })
        }

        #[inline(always)]
        fn across<const PAIRS: usize>(_: Avx2<PAIRS>, line: &[Self; LANES + TAPS], taps: [__m256i; PAIRS]) -> Line {
            // SAFETY: a value of the type of the filters tells that the processor has it
            unsafe { Avx2::across(line, taps) }
        }
    }

    impl Filtered for u16 {
        #[inline(always)]
        fn taps_across<const PAIRS: usize>(taps: &Taps) -> [__m256i; PAIRS] {
            Avx2::<PAIRS>::words(taps)
        }

        #[inline(always)]
        fn across<const PAIRS: usize>(_: Avx2<PAIRS>, line: &[Self; LANES + TAPS], taps: [__m256i; PAIRS]) -> Line {
            // SAFETY: as above
            unsafe { Avx2::across_deep(line, taps) }
        }
    }

    impl<S: Filtered, const PAIRS: usize> Filters<S> for Avx2<PAIRS> {
        type Across = [__m256i; PAIRS];
        type Down = [__m256i; PAIRS];

        #[inline(always)]
        fn taps_across(self, taps: &Taps) -> [__m256i; PAIRS] {
            S::taps_across(taps)
        }

        #[inline(always)]
        fn taps_down(self, taps: &Taps) -> [__m256i; PAIRS] {
            Self::words(taps)
        }

        #[inline(always)]
        fn down(self, lines: &[Line; TAPS], taps: [__m256i; PAIRS], rounding: i32, shift: u32) -> Line {
            // SAFETY: a value of this type tells that the processor has it
            unsafe { Self::down(lines, taps, rounding, shift) }
        }

        #[inline(always)]
        fn across(self, line: &[S; LANES + TAPS], taps: [__m256i; PAIRS]) -> Line {
            S::across(self, line, taps)
        }
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    fn store(values: __m256i) -> Line {
        let mut out = [0; LANES];
        // SAFETY: the array has the size of the register
        unsafe { _mm256_storeu_si256(out.as_mut_ptr().cast(), values) };
        out
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    fn load(line: &Line) -> __m256i {
        // SAFETY: the array has the size of the register
        unsafe { _mm256_loadu_si256(line.as_ptr().cast()) }
    }
}

/// Filters a column of a block from `from` on, where the first taps of both directions are.
#[inline(always)]
fn filter_column<S: Pixel>(
    pass: &Pass,
    from: (&[S], usize),
    (x, height): (usize, usize),
    filters: impl Filters<S>,
    between: &mut Between,
    out: &mut impl Target,
) {
    if pass.columns.is_none() && pass.rows.is_none() && !pass.is_averaged {
        for (y, line) in from.0.chunks(from.1).skip(LEAD).take(height).enumerate() {
            let line: &[S; LANES] = line[x + LEAD..].first_chunk().expect("a border");
            out.put(x, y, line.map(|sample| sample.get() as i16));
        }
        return;
    }
    let lines = if pass.rows.is_some() { height + TAPS - 1 } else { height };
    let skipped = if pass.rows.is_some() { 0 } else { LEAD };
    let across = pass.columns.as_ref().map(|taps| filters.taps_across(taps));
    for (to, line) in between.iter_mut().zip(from.0.chunks(from.1).skip(skipped)).take(lines) {
        if let Some(taps) = across {
            *to = filters.across(line[x..].first_chunk().expect("a border"), taps);
        } else {
            let line: &[S; LANES] = line[x + LEAD..].first_chunk().expect("a border");
            *to = line.map(|sample| (sample.get() as i16) << EXTRA_BITS);
        }
    }
    if let Some(taps) = pass.rows.as_ref().map(|taps| filters.taps_down(taps)) {
        let shift = FILTER_BITS + if pass.is_averaged { 0 } else { EXTRA_BITS };
        let bias = if pass.is_averaged { S::HALF_BIAS } else { 0 };
        let rounding = (1 << (shift - 1)) - (i32::from(bias) << shift);
        for (y, lines) in between.array_windows().take(height).enumerate() {
            out.put(x, y, filters.down(lines, taps, rounding, shift));
        }
        return;
    }
    for (y, &line) in between.iter().take(height).enumerate() {
        out.put(
            x,
            y,
            if pass.is_averaged {
                line.map(|value| value - S::HALF_BIAS)
            } else {
                line.map(|value| (value + (1 << (EXTRA_BITS - 1))) >> EXTRA_BITS)
            },
        );
    }
}

#[inline(always)]
fn filter_any<S: Pixel>(
    pass: &Pass,
    from: (&[S], usize),
    size: (usize, usize),
    filters: impl Filters<S>,
    between: &mut Between,
    out: &mut impl Target,
) {
    for x in (0..size.0).step_by(LANES) {
        filter_column(pass, from, (x, size.1), filters, between, out);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn filter_avx2<S: Pixel, const PAIRS: usize>(
    pass: &Pass,
    from: (&[S], usize),
    size: (usize, usize),
    filters: avx2::Avx2<PAIRS>,
    between: &mut Between,
    out: &mut impl Target,
) {
    filter_any(pass, from, size, filters, between, out);
}

/// Where a block is and how large, in samples of its plane.
#[derive(Clone, Copy)]
pub struct Area {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

impl Area {
    pub const fn size(self) -> (usize, usize) {
        (self.width, self.height)
    }

    pub const fn chroma(self) -> Self {
        Self {
            x: self.x / 2,
            y: self.y / 2,
            width: self.width / 2,
            height: self.height / 2,
        }
    }
}

/// The whole samples of a position and the sixteenths left over.
pub fn position(start: usize, distance: i32, is_chroma: bool, side: usize, limit: usize) -> (i32, i32) {
    let (whole, fraction) = if is_chroma {
        (distance >> 4, distance & 15)
    } else {
        (distance >> 3, (distance & 7) << 1)
    };
    let place = (start as i32 + whole).clamp(-(side as i32) - OUTSIDE, limit as i32 + OUTSIDE);
    (place, fraction)
}

fn filtered<S: Pixel>(
    plane: &ReferencePlane<S>,
    area: Area,
    vector: Vector,
    (filter, is_chroma, is_averaged): (u8, bool, bool),
    between: &mut Between,
    out: &mut impl Target,
) {
    let (x, across) = position(area.x, vector.x, is_chroma, area.width, plane.width);
    let (y, down) = position(area.y, vector.y, is_chroma, area.height, plane.height);
    let pass = Pass {
        columns: taps(filter, area.width, across),
        rows: taps(filter, area.height, down),
        is_averaged,
    };
    let from = (plane.from(x - LEAD as i32, y - LEAD as i32), plane.stride);
    pass.run(from, area.size(), between, out);
}

impl Pass {
    /// Filters a block. The samples begin where the first taps of both directions are.
    fn run<S: Pixel>(&self, from: (&[S], usize), size: (usize, usize), between: &mut Between, out: &mut impl Target) {
        let pass = self;
        #[cfg(target_arch = "x86_64")]
        {
            let taps = [pass.columns.as_ref(), pass.rows.as_ref()];
            if let Some(filters) = avx2::Avx2::<3>::new(taps) {
                // SAFETY: the processor has it
                unsafe { filter_avx2(pass, from, size, filters, between, out) };
                return;
            }
            if let Some(filters) = avx2::Avx2::<4>::new(taps) {
                // SAFETY: as above
                unsafe { filter_avx2(pass, from, size, filters, between, out) };
                return;
            }
        }
        filter_any(pass, from, size, Portable, between, out);
    }
}

/// The samples of a plane that a vector in whole samples points at.
pub fn whole<S: Pixel>(plane: &ReferencePlane<S>, area: Area, vector: Vector) -> (&[S], usize) {
    let (x, _) = position(area.x, vector.x, false, area.width, plane.width);
    let (y, _) = position(area.y, vector.y, false, area.height, plane.height);
    (plane.from(x, y), plane.stride)
}

/// What a block is predicted from.
#[derive(Clone, Copy)]
pub struct Motion<'a, S> {
    pub reference: &'a Reference<S>,
    pub vector: Vector,
}

/// Prediction of a block from one picture, or the average of two.
pub fn predict<S: Pixel>(plane: usize, area: Area, filter: u8, motions: &[Motion<S>], out: &mut Prediction<S>) {
    let is_chroma = plane > 0;
    match motions {
        [one] => {
            let kind = (filter, is_chroma, false);
            let from = &one.reference.planes[plane];
            filtered(from, area, one.vector, kind, &mut out.between, &mut out.samples);
        }
        [a, b] => {
            let kind = (filter, is_chroma, true);
            for (motion, half) in [a, b].into_iter().zip(&mut out.halves) {
                let from = &motion.reference.planes[plane];
                filtered(from, area, motion.vector, kind, &mut out.between, half);
            }
            let [first, second] = &out.halves;
            average(first, second, area.size(), &mut out.samples);
        }
        _ => {}
    }
}

#[inline(always)]
fn average_any<S: Pixel>(a: &Samples, b: &Samples, (width, height): (usize, usize), out: &mut [S; SIDE * SIDE]) {
    let rows = a.as_chunks::<SIDE>().0.iter().zip(b.as_chunks::<SIDE>().0);
    for (to, (a, b)) in out.as_chunks_mut::<SIDE>().0.iter_mut().zip(rows).take(height) {
        let columns = a.as_chunks::<LANES>().0.iter().zip(b.as_chunks::<LANES>().0);
        let columns = to.as_chunks_mut::<LANES>().0.iter_mut().zip(columns);
        for (to, (a, b)) in columns.take(width.div_ceil(LANES)) {
            for ((to, &a), &b) in to.iter_mut().zip(a).zip(b) {
                *to = S::mean_of_halves::<EXTRA_BITS>(a, b);
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn average_avx2<S: Pixel>(a: &Samples, b: &Samples, size: (usize, usize), out: &mut [S; SIDE * SIDE]) {
    average_any(a, b, size, out);
}

/// The rounded average of two predictions.
pub fn average<S: Pixel>(a: &Samples, b: &Samples, size: (usize, usize), out: &mut [S; SIDE * SIDE]) {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: the processor has it
        unsafe { average_avx2(a, b, size, out) };
        return;
    }
    average_any(a, b, size, out);
}

/// Which way a sample lies half between those of a picture.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Halfway {
    Right,
    Below,
    Both,
}

/// A plane of samples between those of another, with borders like that one but for the outermost samples, which stay empty.
pub fn halfway<S: Pixel>(plane: &ReferencePlane<S>, border: usize, way: Halfway) -> Vec<S> {
    const HALF: i32 = 8;
    let taps = |is_wanted: bool| taps(0, SIDE, HALF).filter(|_| is_wanted);
    let pass = Pass {
        columns: taps(way != Halfway::Below),
        rows: taps(way != Halfway::Right),
        is_averaged: false,
    };
    let mut room = Prediction::<S>::default();
    let mut out = vec![S::default(); plane.rows() * plane.stride];
    let end = |size: usize| (size - 2 * border + border) as i32 - TAPS as i32;
    let first = LEAD as i32 - border as i32;
    let (right, bottom) = (end(plane.stride), end(plane.rows()));
    for y in (first..bottom).step_by(SIDE) {
        let height = SIDE.min((bottom - y) as usize);
        for x in (first..right).step_by(SIDE) {
            let width = SIDE.min((right - x) as usize);
            let from = (plane.from(x - LEAD as i32, y - LEAD as i32), plane.stride);
            pass.run(from, (width, height), &mut room.between, &mut room.samples);
            let rows = out[plane.place(x, y)..].chunks_mut(plane.stride);
            for (to, from) in rows.zip(room.samples.chunks(SIDE)).take(height) {
                to[..width].copy_from_slice(&from[..width]);
            }
        }
    }
    out
}
