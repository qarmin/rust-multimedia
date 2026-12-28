//! The blocks of one frame: partition, modes, transforms and tokens, tile by tile.

mod commit;
mod evaluate;
mod from_others;
mod plan;
mod references;
mod syntax;
mod transform_coder;

use std::{
    ops::Range,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
};

use from_others::Hints;
use transform_coder::TransformCoder;

use crate::encoders::vp9::{
    effort::Effort,
    inter::Surroundings,
    loop_filter::BlockFacts,
    motion::{Lookup, Neighbour, VectorPrices},
    picture::{Picture, Reference},
    pixel::Pixel,
    probabilities::Probabilities,
    symbols::Recorder,
    types::{BlockSize, Interpolation, Mode, RefKind, Refs, TransformSize, TransformType, Vector},
};

/// In 8x8 units.
const SUPERBLOCK: usize = 8;
const PLANES: usize = 3;
/// Samples of a side of the largest block.
const BLOCK: usize = 64;

/// What is kept of every 8x8 block of a frame.
#[derive(Clone, Copy, Default)]
pub struct Unit {
    size: BlockSize,
    transform: TransformSize,
    skip: bool,
    mode: Mode,
    refs: Refs,
    vectors: [Vector; 2],
    interpolation: Interpolation,
}

impl Unit {
    const fn is_inter(&self) -> bool {
        self.refs[0].is_some()
    }

    const fn neighbour(self) -> Neighbour {
        Neighbour {
            refs: self.refs,
            mode: self.mode,
            vectors: self.vectors,
        }
    }
}

/// A transform block as it will be written.
struct Tx {
    plane: usize,
    /// In 4x4 units of the plane, relative to the block.
    x: usize,
    y: usize,
    size: TransformSize,
    kind: TransformType,
    /// Where its levels end in those of the block; they start where the ones before it end.
    end: usize,
}

/// How a block is predicted.
#[derive(Clone, Copy)]
enum Prediction {
    Intra([Mode; 2]),
    Inter(Motion),
}

#[derive(Clone, Copy)]
struct Motion {
    refs: Refs,
    /// One for each reference.
    vectors: [Vector; 2],
    mode: Mode,
    interpolation: Interpolation,
    /// The vectors that new ones are coded against.
    best: [Vector; 2],
}

impl Motion {
    const fn count(&self) -> usize {
        1 + self.refs[1].is_some() as usize
    }

    /// Whether the interpolation makes a difference.
    fn has_fractions(&self) -> bool {
        self.vectors[..self.count()].iter().any(|vector| !vector.is_whole())
    }
}

#[derive(Clone, Copy)]
struct Choice {
    prediction: Prediction,
    transform: TransformSize,
    /// Nothing but the prediction is coded.
    skip: bool,
    cost: f32,
}

impl Choice {
    const fn is_inter(&self) -> bool {
        matches!(self.prediction, Prediction::Inter(..))
    }

    /// The transform size that the block counts as having.
    const fn effective_transform(&self, size: BlockSize) -> TransformSize {
        if self.skip && self.is_inter() {
            size.max_transform()
        } else {
            self.transform
        }
    }
}

/// What the blocks next to a superblock and inside it were like, by 4x4 or 8x8 units of the superblock, one bit each where possible.
#[derive(Clone, Copy, Default)]
struct Edges {
    above_nonzero: [u16; PLANES],
    left_nonzero: [u16; PLANES],
    above_partition: [u8; SUPERBLOCK],
    left_partition: [u8; SUPERBLOCK],
}

impl Edges {
    /// Of a block of a plane at 4x4 units (`x`, `y`) of the superblock: how many of the two sides have coefficients next to it.
    const fn context(&self, plane: usize, x: usize, y: usize, units: usize) -> usize {
        let mask = (1_u32 << units) - 1;
        let above = self.above_nonzero[plane] as u32 >> x & mask != 0;
        let left = self.left_nonzero[plane] as u32 >> y & mask != 0;
        above as usize + left as usize
    }

    /// Remembers whether a block has coefficients; `inside` says how many of its columns and rows are part of the picture.
    fn set(&mut self, plane: usize, [x, y]: [usize; 2], units: [usize; 2], inside: [usize; 2], has: bool) {
        let fill = |bits: &mut u16, start: usize, units: usize, inside: usize| {
            let mask = |count: usize| ((1_u32 << count) - 1) << start;
            *bits &= !(mask(units) as u16);
            if has {
                *bits |= mask(inside.min(units)) as u16;
            }
        };
        fill(&mut self.above_nonzero[plane], x, units[0], inside[0]);
        fill(&mut self.left_nonzero[plane], y, units[1], inside[1]);
    }
}

pub struct FrameInput<'a, S> {
    pub effort: Effort,
    pub source: &'a Picture<S>,
    /// By `RefKind`; all are missing in key frames, the last one is there in all others.
    pub references: [Option<&'a Reference<S>>; 3],
    /// The blocks of the frame before, if vectors may be predicted from it.
    pub previous: Option<&'a [Unit]>,
    pub probabilities: &'a Probabilities,
    pub width: usize,
    pub height: usize,
    /// Of the quantiser: the first coefficient and all others.
    pub steps: [i32; 2],
    /// Columns of the tiles in 8x8 units, from left to right.
    pub tiles: &'a [Range<usize>],
    pub threads: usize,
}

pub struct FrameOutput<S> {
    pub recon: Picture<S>,
    /// Of every tile.
    pub symbols: Vec<Recorder>,
    pub units: Vec<Unit>,
}

struct FrameCoder<'a, S> {
    effort: Effort,
    source: &'a Picture<S>,
    recon: Picture<S>,
    references: [Option<&'a Reference<S>>; 3],
    previous: Option<&'a [Unit]>,
    probabilities: &'a Probabilities,
    vector_prices: VectorPrices,
    transforms: Box<TransformCoder>,
    columns: usize,
    rows: usize,
    /// Columns of the tile; no blocks outside of them are looked at.
    tile: Range<usize>,
    units: Vec<Unit>,
    edges: Edges,
    /// Of the planes of a block, `BLOCK` samples a row.
    predictions: Vec<[S; BLOCK * BLOCK]>,
    /// Without gaps between the rows of the block.
    residuals: Vec<[i16; BLOCK * BLOCK]>,
}

/// Where a block lies in a plane, in 4x4 units.
#[derive(Clone, Copy)]
struct Geometry {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    plane_width: usize,
    plane_height: usize,
}

impl Geometry {
    /// Columns and rows inside of the picture.
    fn visible(&self) -> [usize; 2] {
        [
            self.width.min(self.plane_width - self.x),
            self.height.min(self.plane_height - self.y),
        ]
    }

    /// The place in the superblock.
    const fn local(&self, plane: usize) -> [usize; 2] {
        let mask = ((SUPERBLOCK * 2) >> (plane > 0) as usize) - 1;
        [self.x & mask, self.y & mask]
    }

    /// Of the transform blocks that lie in the picture, row by row.
    fn blocks(&self, units: usize) -> impl Iterator<Item = [usize; 2]> + use<> {
        let [width, height] = self.visible();
        (0..height)
            .step_by(units)
            .flat_map(move |y| (0..width).step_by(units).map(move |x| [x, y]))
    }
}

pub fn filter_facts(units: &[Unit]) -> Vec<BlockFacts> {
    units
        .iter()
        .map(|unit| BlockFacts {
            size: unit.size,
            transform: unit.transform,
            has_residual: !unit.is_inter() || !unit.skip,
        })
        .collect()
}

impl<S: Pixel> Lookup for FrameCoder<'_, S> {
    fn neighbour(&self, column: usize, row: usize, offset: [i8; 2]) -> Option<Neighbour> {
        let row = row.checked_add_signed(isize::from(offset[0]))?;
        let column = column.checked_add_signed(isize::from(offset[1]))?;
        (row < self.rows && self.tile.contains(&column)).then(|| self.units[row * self.columns + column].neighbour())
    }

    fn before(&self, column: usize, row: usize) -> Option<Neighbour> {
        self.previous
            .map(|units| units[row * self.columns + column].neighbour())
    }

    /// In a frame without a later one, the frame before may still have used that number.
    fn are_opposite(&self, a: RefKind, b: RefKind) -> bool {
        self.has_pairs() && (a == RefKind::Later) != (b == RefKind::Later)
    }
}

/// Column and row in 8x8 units.
type Place = (usize, usize);

/// Chooses how to code a frame and records it. The result does not depend on the number of threads.
pub fn code<S: Pixel>(input: &FrameInput<'_, S>) -> FrameOutput<S> {
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::with_capacity(input.tiles.len()));
    let work = || {
        while let Some(tile) = input.tiles.get(next.fetch_add(1, Ordering::Relaxed)) {
            let output = code_tile(input, tile.clone());
            done.lock().unwrap_or_else(PoisonError::into_inner).push(output);
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..input.threads.min(input.tiles.len()) {
            scope.spawn(work);
        }
        work();
    });
    let mut outputs = done.into_inner().unwrap_or_else(PoisonError::into_inner);
    outputs.sort_by_key(|(tile, _)| tile.start);
    let mut outputs = outputs.into_iter();
    let Some((
        _,
        FrameOutput {
            mut recon,
            mut symbols,
            mut units,
        },
    )) = outputs.next()
    else {
        return FrameOutput {
            recon: Picture::new(input.width, input.height),
            symbols: Vec::new(),
            units: Vec::new(),
        };
    };
    let columns = input.width.div_ceil(8);
    for (tile, output) in outputs {
        for (to, from) in units.chunks_mut(columns).zip(output.units.chunks(columns)) {
            to[tile.clone()].copy_from_slice(&from[tile.clone()]);
        }
        recon.copy_columns(&output.recon, tile.start * 8..tile.end.next_multiple_of(SUPERBLOCK) * 8);
        symbols.extend(output.symbols);
    }
    FrameOutput { recon, symbols, units }
}

/// Codes one tile; only its part of the picture and of the blocks is set.
fn code_tile<S: Pixel>(input: &FrameInput<'_, S>, tile: Range<usize>) -> (Range<usize>, FrameOutput<S>) {
    let (columns, rows) = (input.width.div_ceil(8), input.height.div_ceil(8));
    let mut coder = FrameCoder {
        effort: input.effort,
        source: input.source,
        recon: Picture::new(input.width, input.height),
        references: input.references,
        previous: input.previous,
        probabilities: input.probabilities,
        vector_prices: VectorPrices::new(input.probabilities),
        transforms: Box::new(TransformCoder::new(input.steps, input.probabilities, S::MORE_BITS)),
        columns,
        rows,
        tile: tile.clone(),
        units: vec![Unit::default(); columns * rows],
        edges: Edges::default(),
        predictions: vec![[S::default(); BLOCK * BLOCK]; PLANES],
        residuals: vec![[0; BLOCK * BLOCK]; PLANES],
    };
    let mut symbols = Recorder::default();
    let mut above = vec![Edges::default(); tile.len().div_ceil(SUPERBLOCK)];
    for row in (0..rows).step_by(SUPERBLOCK) {
        coder.edges = Edges::default();
        for (above, column) in above.iter_mut().zip(tile.clone().step_by(SUPERBLOCK)) {
            coder.edges.above_nonzero = above.above_nonzero;
            coder.edges.above_partition = above.above_partition;
            coder.superblock((column, row), &mut symbols);
            *above = coder.edges;
        }
    }
    let output = FrameOutput {
        recon: coder.recon,
        symbols: vec![symbols],
        units: coder.units,
    };
    (tile, output)
}

impl<S: Pixel> FrameCoder<'_, S> {
    const fn is_key(&self) -> bool {
        self.references[0].is_none()
    }

    /// Whether blocks may be predicted from two frames: only where they lie on both sides.
    const fn has_pairs(&self) -> bool {
        self.references[RefKind::Later as usize].is_some()
    }

    fn superblock(&mut self, place: Place, symbols: &mut Recorder) {
        let before = self.state(place, BlockSize::B64x64);
        let (_, plan) = self.plan(place, BlockSize::B64x64, Hints::default(), f32::INFINITY);
        self.set_state(place, BlockSize::B64x64, &before);
        if let Some(plan) = &plan {
            self.write_plan(place, BlockSize::B64x64, plan, symbols);
        }
    }

    fn around(&self, place: Place, size: BlockSize) -> Surroundings {
        Surroundings {
            column: place.0,
            row: place.1,
            size,
            columns: self.columns,
            rows: self.rows,
        }
    }

    fn geometry(&self, plane: usize, place: Place, size: BlockSize) -> Geometry {
        let scale = |units: usize| (units * 2) >> usize::from(plane > 0);
        Geometry {
            x: scale(place.0),
            y: scale(place.1),
            width: scale(size.columns()),
            height: scale(size.rows()),
            plane_width: scale(self.columns),
            plane_height: scale(self.rows),
        }
    }

    /// What later blocks see of the blocks in an area, to go back to after trying something.
    fn state(&self, place: Place, size: BlockSize) -> (Vec<Unit>, Edges) {
        let columns = size.columns().min(self.columns - place.0);
        let rows = size.rows().min(self.rows - place.1);
        let mut units = Vec::with_capacity(columns * rows);
        for row in place.1..place.1 + rows {
            units.extend_from_slice(&self.units[row * self.columns + place.0..][..columns]);
        }
        (units, self.edges)
    }

    fn set_state(&mut self, place: Place, size: BlockSize, (units, edges): &(Vec<Unit>, Edges)) {
        let columns = size.columns().min(self.columns - place.0);
        for (index, row) in units.chunks(columns).enumerate() {
            self.units[(place.1 + index) * self.columns + place.0..][..columns].copy_from_slice(row);
        }
        self.edges = *edges;
    }

    fn remember(&mut self, place: Place, size: BlockSize, choice: &Choice) {
        let (mode, refs, vectors, interpolation) = match choice.prediction {
            Prediction::Intra(modes) => (modes[0], Refs::default(), Default::default(), Interpolation::default()),
            Prediction::Inter(motion) => (motion.mode, motion.refs, motion.vectors, motion.interpolation),
        };
        let unit = Unit {
            size,
            transform: choice.effective_transform(size),
            skip: choice.skip,
            mode,
            refs,
            vectors,
            interpolation,
        };
        let columns = size.columns().min(self.columns - place.0);
        let rows = size.rows().min(self.rows - place.1);
        for row in place.1..place.1 + rows {
            self.units[row * self.columns + place.0..][..columns].fill(unit);
        }
    }
}
