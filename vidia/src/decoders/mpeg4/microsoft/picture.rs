//! Decoding the macroblocks of one picture.

use super::{
    super::{
        block::{BLOCKS, LUMA_BLOCKS},
        motion::{Motion, Shape},
        vop::{INTER_WITH_FOUR_VECTORS, INTRA, INTRA_WITH_QUANTIZER, MAX_UNREAD_BYTES, STUFFING, block_place},
    },
    Version,
    block::{Directed, Edge, IntraMode, Neighbours, Stream},
    codes::Tables,
    header::{Coding, alternates_rounding},
    options::Options,
    predicted::{Inter, neighbours},
    smooth,
};
use crate::decoders::common::{
    blocks::{
        picture::{MACROBLOCK, Plane, put_block},
        transform,
    },
    interrupt,
};

pub(super) type Fault = &'static str;

/// Patterns of coded blocks have one bit for each, the first block in the highest one.
const PATTERNS: u8 = 1 << BLOCKS;
const CHROMA_PATTERNS: u8 = 1 << (BLOCKS - LUMA_BLOCKS);
const LUMA_MASK: u8 = 0b11_1100;
/// Samples of a block outside the picture.
const GRAY_SUM: i32 = 128 * 64;

/// What a macroblock begins with.
struct Kind {
    is_intra: bool,
    /// Only in version 1.
    has_four_vectors: bool,
    predicts_ac: bool,
    pattern: u8,
}

/// Last blocks of one plane, `None` for those of predicted macroblocks.
struct Grid {
    width: usize,
    edges: Vec<Option<Edge>>,
}

impl Grid {
    fn new(width: usize, count: usize) -> Self {
        Self {
            width,
            edges: vec![None; count],
        }
    }

    /// Blocks above `first_row` do not count.
    fn neighbours(&self, (x, y): (usize, usize), first_row: usize) -> Neighbours<'_> {
        let index = y * self.width + x;
        let above = (y > first_row).then(|| index - self.width);
        let left_of = |index: usize| (x > 0).then(|| self.edges[index - 1].as_ref()).flatten();
        Neighbours {
            left: left_of(index),
            above_left: above.and_then(left_of),
            above: above.and_then(|index| self.edges[index].as_ref()),
        }
    }
}

pub(super) struct Decoding<'d> {
    pub(super) tables: &'d Tables,
    pub(super) stream: Stream<'d>,
    /// Rows of macroblocks in a slice.
    pub(super) slice_rows: usize,
    /// Of predicted pictures of `WMV2`.
    pub(super) options: Option<Options>,
    pub(super) is_smoothed: bool,
    /// Intra macroblocks are predicted from the samples around them.
    pub(super) predicts_from_samples: bool,
    pub(super) past: Option<&'d [Plane; 3]>,
    pub(super) rounds_down: bool,
    /// Blocks are only read when it is false.
    pub(super) has_samples: bool,
}

pub(super) struct State {
    pub(super) columns: usize,
    pub(super) planes: [Plane; 3],
    pub(super) motions: Vec<Motion>,
    grids: [Grid; 3],
    /// Whether the blocks of luma are coded, which the pattern of the next ones is predicted from.
    coded: Vec<bool>,
    /// Last intra block of each plane in the row, which version 1 predicts the next one from.
    last: [Option<Edge>; 3],
    /// First row of macroblocks of the slice.
    pub(super) first_row: usize,
    /// Macroblocks that are not skipped, which the last filter needs.
    changed: Vec<bool>,
}

/// A picture as far as it could be decoded. The rest of a damaged one is taken from the past one.
pub(super) struct Decoded {
    pub(super) planes: [Plane; 3],
    /// What the end of an intra picture says.
    pub(super) alternates_rounding: bool,
    pub(super) result: Result<(), Fault>,
}

fn conceal(planes: &mut [Plane; 3], past: &[Plane; 3], columns: usize, done: usize) {
    let count = planes[0].samples.len() / (MACROBLOCK * MACROBLOCK);
    for index in done..count {
        for (plane, (to, from)) in planes.iter_mut().zip(past).enumerate() {
            let size = if plane == 0 { MACROBLOCK } else { MACROBLOCK / 2 };
            for line in index / columns * size..(index / columns + 1) * size {
                let start = line * to.width + index % columns * size;
                to.samples[start..start + size].copy_from_slice(&from.samples[start..start + size]);
            }
        }
    }
}

impl Decoding<'_> {
    pub(super) fn run(mut self, (columns, rows): (usize, usize)) -> Decoded {
        let new = if self.has_samples {
            Plane::new
        } else {
            Plane::without_samples
        };
        let plane = |size: usize| new(columns * size, rows * size);
        let blocks = if self.has_samples { columns * rows } else { 0 };
        let mut state = State {
            columns,
            planes: [plane(MACROBLOCK), plane(MACROBLOCK / 2), plane(MACROBLOCK / 2)],
            motions: vec![Motion::default(); columns * rows],
            grids: [
                Grid::new(2 * columns, 4 * blocks),
                Grid::new(columns, blocks),
                Grid::new(columns, blocks),
            ],
            coded: vec![false; 4 * columns * rows],
            last: [None; 3],
            first_row: 0,
            changed: vec![false; columns * rows],
        };
        let mut done = 0;
        let mut result = self.macroblocks(&mut state, &mut done);
        let mut alternates = false;
        if result.is_ok() {
            if self.stream.header.is_intra {
                alternates = alternates_rounding(&mut self.stream.bits, self.stream.version);
            }
            if self.stream.bits.remaining() / 8 > MAX_UNREAD_BYTES {
                result = Err("data behind the last macroblock");
            }
        } else if let Some(past) = self.past.filter(|_| self.has_samples) {
            conceal(&mut state.planes, past, columns, done);
        }
        if self.is_smoothed && self.has_samples {
            smooth::smooth(&mut state.planes, &state.changed, columns, self.stream.header.quantizer);
        }
        Decoded {
            planes: state.planes,
            alternates_rounding: alternates,
            result,
        }
    }

    fn macroblocks(&mut self, state: &mut State, done: &mut usize) -> Result<(), Fault> {
        for index in 0..state.motions.len() {
            let place = (index % state.columns, index / state.columns);
            if place.1.is_multiple_of(self.slice_rows) {
                state.first_row = place.1;
            }
            if place.0 == 0 {
                if interrupt::requested() {
                    return Err(interrupt::STOPPED);
                }
                state.last = [None; 3];
            }
            self.macroblock(state, place)?;
            if self.stream.bits.is_overread() {
                return Err("end of the picture before its last macroblock");
            }
            *done = index + 1;
        }
        Ok(())
    }

    fn macroblock(&mut self, state: &mut State, place: (usize, usize)) -> Result<(), Fault> {
        let index = place.1 * state.columns + place.0;
        let is_skipped = if let Some(options) = &self.options {
            options.skipped[index]
        } else {
            !self.stream.header.is_intra && self.stream.header.has_skipped && self.stream.bits.flag()
        };
        if is_skipped {
            return self.reconstruct(state, place, &Inter::SKIPPED);
        }
        state.changed[index] = true;
        let kind = self.kind()?;
        if kind.is_intra {
            return self.intra(state, place, &kind);
        }
        let neighbours = neighbours(state, place);
        let mut inter = Inter {
            pattern: kind.pattern,
            ..Inter::SKIPPED
        };
        inter.motion = if kind.has_four_vectors {
            let mut vectors = [[0; 2]; LUMA_BLOCKS];
            for block in 0..LUMA_BLOCKS {
                vectors[block] = self.vector(neighbours.predict(block, &vectors))?;
            }
            Motion {
                shape: Shape::Quarters,
                vectors,
            }
        } else {
            let predicted = self.chosen_vector(&neighbours);
            self.choose_codes(kind.pattern);
            inter.splits = self.splits(kind.pattern);
            let vector = self.vector(predicted)?;
            let has_quarters = self.options.as_ref().is_some_and(|options| options.has_quarters);
            inter.is_shifted = has_quarters && (vector[0] | vector[1]) & 1 != 0 && self.stream.bits.flag();
            Motion::whole(vector)
        };
        state.motions[index] = inter.motion;
        self.reconstruct(state, place, &inter)
    }

    fn kind(&mut self) -> Result<Kind, Fault> {
        const FAULT: Fault = "type of a macroblock";
        let bits = &mut self.stream.bits;
        if self.stream.version >= Version::Three {
            let codes = if self.stream.header.is_intra {
                &self.tables.intra_patterns
            } else if let Some(options) = &self.options {
                &self.tables.late_macroblocks[options.type_codes]
            } else {
                &self.tables.macroblocks
            };
            let code = codes.read(bits).ok_or(FAULT)?;
            let is_intra = code < PATTERNS;
            return Ok(Kind {
                is_intra,
                has_four_vectors: false,
                predicts_ac: is_intra && bits.flag(),
                pattern: code % PATTERNS,
            });
        }
        let mut has_four_vectors = false;
        let (is_intra, predicts_ac, chroma) = if self.stream.version == Version::One {
            let (kind, chroma) = self.tables.first_macroblocks[usize::from(self.stream.header.is_intra)]
                .read(bits)
                .ok_or(FAULT)?;
            if kind == STUFFING {
                return Err(FAULT);
            }
            has_four_vectors = kind == INTER_WITH_FOUR_VECTORS;
            (matches!(kind, INTRA | INTRA_WITH_QUANTIZER), false, chroma)
        } else if self.stream.header.is_intra {
            let chroma = self.tables.intra_chroma.read(bits).ok_or(FAULT)?;
            (true, bits.flag(), chroma)
        } else {
            let code = self.tables.short_macroblocks.read(bits).ok_or(FAULT)?;
            let is_intra = code >= CHROMA_PATTERNS;
            (is_intra, is_intra && bits.flag(), code % CHROMA_PATTERNS)
        };
        let luma = self
            .tables
            .luma_patterns
            .read(bits)
            .ok_or("coded blocks of a macroblock")?;
        let is_inverted = match self.stream.version {
            Version::One => !self.stream.header.is_intra,
            _ => !is_intra && chroma != CHROMA_PATTERNS - 1,
        };
        let pattern = (luma * CHROMA_PATTERNS) | chroma;
        Ok(Kind {
            is_intra,
            has_four_vectors,
            predicts_ac,
            pattern: if is_inverted { pattern ^ LUMA_MASK } else { pattern },
        })
    }

    /// Reads the codes of the coefficients if the macroblock has any and tells them itself.
    fn choose_codes(&mut self, pattern: u8) {
        let Stream { header, bits, .. } = &mut self.stream;
        if header.has_codes_per_macroblock && pattern != 0 {
            header.luma = Coding::read(bits);
            header.chroma = header.luma;
        }
    }

    fn intra(&mut self, state: &mut State, place: (usize, usize), kind: &Kind) -> Result<(), Fault> {
        // later versions predict across slices
        let first_row = if self.stream.version < Version::Wmv1 {
            state.first_row
        } else {
            0
        };
        let directions = if self.predicts_from_samples {
            Some(
                self.tables
                    .directions
                    .read(&mut self.stream.bits)
                    .ok_or("direction of a prediction")?,
            )
        } else {
            None
        };
        let is_predicted = self.stream.header.is_intra && self.stream.version >= Version::Three;
        let pattern = if is_predicted {
            unpredicted_pattern(state, place, kind.pattern)
        } else {
            kind.pattern
        };
        self.choose_codes(pattern);
        for block in 0..BLOCKS {
            let is_coded = pattern >> (BLOCKS - 1 - block) & 1 != 0;
            let is_luma = block < LUMA_BLOCKS;
            if !self.has_samples {
                self.tables.blocks.skip_intra(&mut self.stream, is_luma, is_coded)?;
                continue;
            }
            let (grid, size) = if is_luma { (0, 2) } else { (block - LUMA_BLOCKS + 1, 1) };
            let at = (place.0 * size + block % size, place.1 * size + block / 2 % size);
            let mode = IntraMode {
                directed: directions.and_then(|directions| directed(state, directions, block, place)),
                is_luma,
                is_coded,
                predicts_ac: kind.predicts_ac,
            };
            let mut samples = [0; 64];
            let (grid, last) = (&mut state.grids[grid], &mut state.last[grid]);
            let neighbours = if self.stream.version == Version::One {
                Neighbours::only(last.as_ref())
            } else {
                grid.neighbours(at, first_row * size)
            };
            let blocks = &self.tables.blocks;
            let edge = blocks.read_intra(&mut self.stream, mode, neighbours, &mut samples)?;
            *last = Some(edge);
            grid.edges[at.1 * grid.width + at.0] = Some(edge);
            transform::inverse(&mut samples);
            let (plane, at, step) = block_place(block, place, false);
            put_block(&mut state.planes[plane], at, step, &samples);
        }
        Ok(())
    }
}

/// How a block is predicted when samples count. `None` for the last block of luma, which follows the usual rule.
fn directed(
    state: &State,
    (luma_above, chroma_above): (bool, bool),
    block: usize,
    place: (usize, usize),
) -> Option<Directed> {
    let from_above = match block {
        0 => luma_above,
        1 => false,
        2 => true,
        3 => return None,
        _ => chroma_above,
    };
    if matches!(block, 1 | 2) {
        return Some(Directed { from_above, sum: None });
    }
    let (plane, (x, y), _) = block_place(block, place, false);
    let plane = &state.planes[plane];
    let start = if from_above {
        y.checked_sub(8).map(|y| (x, y))
    } else {
        x.checked_sub(8).map(|x| (x, y))
    };
    let sum = start.map(|(x, y)| {
        let rows = plane.samples.chunks_exact(plane.width).skip(y).take(8);
        rows.flat_map(|row| &row[x..x + 8])
            .map(|&sample| i32::from(sample))
            .sum()
    });
    Some(Directed {
        from_above,
        sum: Some(sum.unwrap_or(GRAY_SUM)),
    })
}

/// The blocks that are coded, when those of luma are told as differences to what is expected.
fn unpredicted_pattern(state: &mut State, place: (usize, usize), pattern: u8) -> u8 {
    (0..LUMA_BLOCKS).fold(pattern, |pattern, block| {
        let at = (place.0 * 2 + block % 2, place.1 * 2 + block / 2);
        let shift = BLOCKS - 1 - block;
        let pattern = pattern ^ u8::from(predicted_pattern(state, at)) << shift;
        state.coded[at.1 * 2 * state.columns + at.0] = pattern >> shift & 1 != 0;
        pattern
    })
}

/// Whether a block of luma is expected to be coded, from those around it.
fn predicted_pattern(state: &State, (x, y): (usize, usize)) -> bool {
    let width = 2 * state.columns;
    let at = |left: usize, up: usize| x >= left && y >= up && state.coded[(y - up) * width + x - left];
    let (left, above) = (at(1, 0), at(0, 1));
    if left == above { above } else { !at(1, 1) }
}
