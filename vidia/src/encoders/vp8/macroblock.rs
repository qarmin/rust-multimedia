//! What every macroblock of a frame becomes: moved from the frame before or from the golden one, or predicted inside of the frame.

use std::{
    sync::{Mutex, OnceLock, PoisonError},
    thread,
};

use crate::{
    decoders::vp8::rebuilding::{self, BlockMode, LumaMode},
    encoders::vp8::{
        canvas::Canvas,
        intra::{BlockModes, Choice, Intra, IntraCoder, Place, Samples, is_promising},
        modes::ModeProbabilities,
        motion::{Motion, Move},
        reference::{MB, Picture, Refinement, Vector, deviation},
        residual::{Around, Coded, Edge, LUMA_BLOCKS, Quantizer, Residual},
        tokens::{Kind, Levels, price},
        vectors::{BlockVectors, Candidates, VectorBook},
    },
};

/// The other reference is coded as well when its differences are at most this many times larger.
const CLOSE: f32 = 1.15;
/// Macroblocks that a row stays behind the one above it.
const HEAD_START: usize = 2;
const NO_VECTORS: BlockVectors = [[0; 2]; LUMA_BLOCKS];
/// The modes that neighbours without modes of their own stand for.
pub const NO_MODES: BlockModes = [BlockMode::Dc; LUMA_BLOCKS];

#[derive(Clone, Copy)]
pub enum Prediction {
    Moved { motion: Motion, is_golden: bool },
    Intra(Intra),
}

pub struct Macroblock {
    pub prediction: Prediction,
    /// None when nothing but the prediction is needed.
    pub residual: Option<Box<Residual>>,
}

impl Macroblock {
    pub const fn has_second_luma(&self) -> bool {
        match self.prediction {
            Prediction::Moved { motion, .. } => matches!(motion, Motion::Whole(_)),
            Prediction::Intra(intra) => !matches!(intra.luma, LumaMode::Blocks),
        }
    }

    /// The modes and vectors that the macroblocks around take their probabilities from.
    pub const fn modes(&self) -> &BlockModes {
        match &self.prediction {
            Prediction::Moved { .. } => &NO_MODES,
            Prediction::Intra(intra) => &intra.blocks,
        }
    }

    /// The vector for those around, and whether there are several.
    const fn vector(&self) -> Option<(Vector, bool)> {
        match &self.prediction {
            Prediction::Moved { motion, .. } => Some((motion.last(), matches!(motion, Motion::Split(_)))),
            Prediction::Intra(_) => None,
        }
    }

    const fn vectors(&self) -> BlockVectors {
        match &self.prediction {
            Prediction::Moved { motion, .. } => motion.vectors(),
            Prediction::Intra(_) => NO_VECTORS,
        }
    }

    /// Goes through the tokens; `code` returns whether a block has any besides the end.
    pub fn visit(&self, around: &mut Around, code: impl FnMut(&Levels, Kind, usize) -> bool) {
        if let Some(residual) = &self.residual {
            residual.visit(around, code);
        } else {
            around.above.clear(self.has_second_luma());
            around.left.clear(self.has_second_luma());
        }
    }
}

/// What a frame can be predicted from.
#[derive(Clone, Copy)]
pub struct References<'a> {
    pub last: &'a Picture,
    /// None when it is the same as the last one.
    pub golden: Option<&'a Picture>,
}

/// Prices of the decisions between the frames that a macroblock comes from.
pub struct ReferenceBits {
    pub intra: f32,
    pub last: f32,
    pub golden: f32,
}

impl ReferenceBits {
    /// `moved` is the probability of a macroblock being intra, `last` the one of not being golden.
    pub fn new(intra: u8, last: u8) -> Self {
        let moved = price(intra, true);
        Self {
            intra: price(intra, false),
            last: moved + price(last, false),
            golden: moved + price(last, true),
        }
    }
}

/// The last row of the samples of a macroblock.
struct Bottom {
    luma: [u8; MB],
    chroma: [[u8; MB / 2]; 2],
}

/// A decided macroblock with what the row below needs.
struct Cell {
    block: Macroblock,
    edge: Edge,
    bottom: Bottom,
    /// Differences to the best prediction from another frame, and those from the mean.
    missed: f32,
    detail: f32,
}

/// How much is tried to make a frame smaller.
#[derive(Debug, Clone, Copy)]
pub struct Effort {
    /// How many modes of a small intra block are coded to find the best.
    pub block_modes: usize,
    pub refinement: Refinement,
    /// How many ways to divide a macroblock are coded.
    pub divisions: usize,
    /// How many times as large as those to another frame the differences to the best prediction from the same frame may
    /// be for it to be coded.
    pub far_off: f32,
}

pub struct FrameCoder<'a> {
    pub vectors: VectorBook,
    pub source: &'a Picture,
    /// None in key frames.
    pub references: Option<(References<'a>, ReferenceBits)>,
    pub modes: &'a ModeProbabilities,
    pub quantizer: Quantizer,
    pub effort: Effort,
}

impl FrameCoder<'_> {
    fn moved(&self, way: &Move<'_>, source: &Samples, place: &Place<'_>) -> Choice<Prediction> {
        let mut samples = way.predicted((place.column * MB, place.row * MB));
        let chroma = self.quantizer.chroma(&source.chroma, &samples.chroma, place.around);
        let luma = match way.motion {
            Motion::Whole(_) => {
                let luma = self.quantizer.luma(&source.luma, &samples.luma, place.around);
                Coded {
                    levels: (Some(luma.levels.0), luma.levels.1),
                    cost: luma.cost,
                    error: luma.error,
                }
            }
            Motion::Split(_) => {
                let luma = self.quantizer.split_luma(&source.luma, &samples.luma, place.around);
                Coded {
                    levels: (None, luma.levels),
                    cost: luma.cost,
                    error: luma.error,
                }
            }
        };
        let (second_luma, levels) = luma.levels;
        let residual = Residual {
            second_luma,
            luma: levels,
            chroma: chroma.levels,
        };
        let (cost, error) = (luma.cost + chroma.cost, luma.error + chroma.error);
        let is_coded = cost < error && !residual.is_empty();
        if is_coded {
            residual.add_luma(&self.quantizer.steps, &mut samples.luma);
            residual.add_chroma(&self.quantizer.steps, &mut samples.chroma);
        }
        Choice {
            mode: Prediction::Moved {
                motion: way.motion,
                is_golden: way.is_golden,
            },
            residual: is_coded.then(|| Box::new(residual)),
            cost: cost.min(error) + self.quantizer.lambda * way.bits,
            samples,
        }
    }

    /// The best way to take a macroblock from another frame, whole or divided, and how far off the best one was before its residual.
    fn choose_move(
        &self,
        references: &(References<'_>, ReferenceBits),
        source: &Samples,
        place: &Place<'_>,
        candidates: &Candidates,
        vectors: [&BlockVectors; 2],
    ) -> (Choice<Prediction>, f32) {
        let at = (place.column, place.row);
        let (mut way, other) = self.choose_references(references, &source.luma, at, candidates);
        let missed = way.difference;
        let mut whole = self.moved(&way, source, place);
        if whole.residual.is_none() {
            return (whole, missed);
        }
        if let Some(other) = other
            && other.difference < way.difference * CLOSE
        {
            let second = self.moved(&other, source, place);
            if second.cost < whole.cost {
                (way, whole) = (other, second);
            }
        }
        let bits = if way.is_golden {
            references.1.golden
        } else {
            references.1.last
        };
        let split = self
            .divide(&way, &source.luma, at, (candidates, vectors), bits)
            .iter()
            .flatten()
            .take(self.effort.divisions)
            .map(|way| self.moved(way, source, place))
            .min_by(|a, b| a.cost.total_cmp(&b.cost));
        let choice = split.filter(|split| split.cost < whole.cost).unwrap_or(whole);
        (choice, missed)
    }

    /// Decides a row of macroblocks while the one above may still be under way.
    fn decide_row(&self, row: usize, planes: [&mut [u8]; 3], cells: &[OnceLock<Cell>]) {
        let size = (self.source.columns(), self.source.rows());
        let columns = size.0;
        let mut canvases = [MB, MB / 2, MB / 2].map(|side| Canvas::new(columns * side, side, row == 0));
        let cell = |index: usize| cells[index].wait();
        let block = |index: usize| &cell(index).block;
        let intra = IntraCoder {
            quantizer: &self.quantizer,
            probabilities: self.modes,
            tried: self.effort.block_modes,
        };
        let mut left = Edge::default();
        for column in 0..columns {
            let index = row * columns + column;
            // blocks on the right edge are also predicted from the macroblock above and to the right
            let (next, end) = (if column == 0 { 0 } else { column + 1 }, (column + 2).min(columns));
            for column in (next..end).filter(|_| row > 0) {
                let bottom = &cell((row - 1) * columns + column).bottom;
                canvases[0].set_above(column * MB, &bottom.luma);
                for (canvas, samples) in canvases[1..].iter_mut().zip(&bottom.chroma) {
                    canvas.set_above(column * MB / 2, samples);
                }
            }
            let (x, y) = ((column * MB) as i32, (row * MB) as i32);
            let source = Samples {
                luma: self.source.planes[0].block(x, y),
                chroma: [1, 2].map(|plane| self.source.planes[plane].block(x / 2, y / 2)),
            };
            let above = if row > 0 {
                cell(index - columns).edge
            } else {
                Edge::default()
            };
            let mut around = Around { above, left };
            let place = Place {
                column,
                row,
                around,
                modes: [(row > 0, columns), (column > 0, 1)]
                    .map(|(exists, back)| if exists { block(index - back).modes() } else { &NO_MODES }),
            };
            let moved = self.references.as_ref().map(|references| {
                let candidates = candidates(block, (column, row), size);
                let vectors = vectors_around(block, (column, row), columns);
                self.choose_move(references, &source, &place, &candidates, vectors.each_ref())
            });
            let (moved, missed) = moved.unzip();
            let intra_price = self
                .references
                .as_ref()
                .map_or(0.0, |(_, bits)| self.quantizer.lambda * bits.intra);
            let far_off = missed.unwrap_or(0.0) * self.effort.far_off;
            let limit = match &moved {
                // nothing is cheaper than no residual
                Some(moved) if moved.residual.is_none() => None,
                Some(_) if !is_promising(&canvases[0], &source.luma, &place, far_off) => None,
                Some(moved) => Some(moved.cost - intra_price),
                None => Some(f32::MAX),
            };
            let inside = limit
                .and_then(|limit| intra.choose(&mut canvases, &source, &place, limit))
                .map(|choice| Choice {
                    mode: Prediction::Intra(choice.mode),
                    residual: choice.residual,
                    cost: choice.cost,
                    samples: choice.samples,
                });
            let choice = inside.or(moved).expect("without a limit there is an intra macroblock");
            canvases[0].store(column * MB, 0, &choice.samples.luma);
            for (canvas, samples) in canvases[1..].iter_mut().zip(&choice.samples.chroma) {
                canvas.store(column * MB / 2, 0, samples);
            }
            let block = Macroblock {
                prediction: choice.mode,
                residual: choice.residual,
            };
            block.visit(&mut around, |levels, kind, _| {
                levels.iter().skip(kind.first()).any(|&level| level != 0)
            });
            left = around.left;
            let decided = Cell {
                block,
                edge: around.above,
                bottom: Bottom {
                    luma: choice.samples.luma[MB - 1],
                    chroma: choice.samples.chroma.map(|plane| plane[MB / 2 - 1]),
                },
                missed: missed.unwrap_or(0.0),
                detail: deviation(&source.luma) as f32,
            };
            cells[index].get_or_init(|| decided);
        }
        for (canvas, plane) in canvases.iter().zip(planes) {
            canvas.copy_to(plane);
        }
    }

    /// The macroblocks of the frame with its picture before the loop filter, or none when a key frame suits it better.
    pub fn decide(&self, threads: usize) -> Option<(Vec<Macroblock>, rebuilding::Picture)> {
        let (columns, rows) = (self.source.columns(), self.source.rows());
        let cells: Vec<OnceLock<Cell>> = (0..columns * rows).map(|_| OnceLock::new()).collect();
        let mut planes = self.source.planes.each_ref().map(|plane| rebuilding::Plane {
            samples: vec![0; plane.width * plane.height],
            width: plane.width,
            height: plane.height,
        });
        let [luma, u, v] = &mut planes;
        let row_size = columns * MB * MB;
        let parts = luma
            .samples
            .chunks_mut(row_size)
            .zip(u.samples.chunks_mut(row_size / 4))
            .zip(v.samples.chunks_mut(row_size / 4))
            .map(|((luma, u), v)| [luma, u, v])
            .enumerate();
        let threads = threads.min(rows).min(columns.div_ceil(HEAD_START));
        if threads <= 1 {
            parts.for_each(|(row, planes)| self.decide_row(row, planes, &cells));
        } else {
            // rows are handed out in order, so the one that a row waits for is always under way
            let parts = Mutex::new(parts);
            let work = || {
                loop {
                    let next = parts.lock().unwrap_or_else(PoisonError::into_inner).next();
                    let Some((row, planes)) = next else { break };
                    self.decide_row(row, planes, &cells);
                }
            };
            thread::scope(|scope| {
                for _ in 0..threads {
                    scope.spawn(work);
                }
            });
        }
        let cells: Vec<Cell> = cells.into_iter().filter_map(OnceLock::into_inner).collect();
        let missed: f32 = cells.iter().map(|cell| cell.missed).sum();
        let detail: f32 = cells.iter().map(|cell| cell.detail).sum();
        let blocks = cells.into_iter().map(|cell| cell.block).collect();
        (missed <= detail).then_some((
            blocks,
            rebuilding::Picture {
                planes,
                known: Vec::new(),
            },
        ))
    }
}

/// The candidates for the vector of a macroblock; `block` gives those before it by their number.
pub fn candidates<'a>(
    block: impl Fn(usize) -> &'a Macroblock,
    (column, row): (usize, usize),
    size: (usize, usize),
) -> Candidates {
    let at = row * size.0 + column;
    let vector = |exists: bool, back: usize| if exists { block(at - back).vector() } else { None };
    let around = [
        vector(row > 0, size.0),
        vector(column > 0, 1),
        vector(row > 0 && column > 0, size.0 + 1),
    ];
    Candidates::find(around, (column, row), size)
}

/// The vectors of the blocks of the macroblocks above and to the left.
pub fn vectors_around<'a>(
    block: impl Fn(usize) -> &'a Macroblock,
    (column, row): (usize, usize),
    columns: usize,
) -> [BlockVectors; 2] {
    let at = row * columns + column;
    [(row > 0, columns), (column > 0, 1)].map(
        |(exists, back)| {
            if exists { block(at - back).vectors() } else { NO_VECTORS }
        },
    )
}
