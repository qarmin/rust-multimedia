//! Decoding the macroblocks of slices.

use std::ops::Range;

use super::{
    block::{BLOCKS, BlockReader, Coding},
    header::{Kind, Picture, Sequence},
    motion::{Motion, Output, Planes, Predictor, Predictors, Reference, Shape, VectorReader, shape_of},
    tables,
};
use crate::decoders::common::{
    Shade,
    blocks::{
        bits::{BitReader, CodeTable},
        picture::{Lines, MACROBLOCK, Plane, Prediction, add_block, put_block, put_lines},
        transform,
    },
    media::Chroma,
};

pub(super) const MISSING_REFERENCE: &str = "picture without the one it is predicted from";

/// No code starts with that many zeros, so a slice ends there.
const END_ZEROS: u32 = 23;
const QUANTIZER_BITS: u32 = 5;
const SLICE_EXTENSION_BITS: u32 = 3;
/// Taller pictures number their slices with more bits.
const MAX_SIMPLE_HEIGHT: u32 = 2800;

type Fault = &'static str;

pub(super) struct Tables {
    increments: CodeTable<u8>,
    types: [CodeTable<u8>; 3],
    patterns: CodeTable<u8>,
    vectors: VectorReader,
    blocks: BlockReader,
}

impl Tables {
    pub(super) fn new() -> Self {
        Self {
            increments: CodeTable::new(tables::ADDRESS_INCREMENTS),
            types: [
                CodeTable::new(tables::INTRA_TYPES),
                CodeTable::new(tables::PREDICTED_TYPES),
                CodeTable::new(tables::BIDIRECTIONAL_TYPES),
            ],
            patterns: CodeTable::new(tables::PATTERNS),
            vectors: VectorReader::new(),
            blocks: BlockReader::new(),
        }
    }
}

/// A picture, or some rows of macroblocks of it, while its slices are decoded.
pub(super) struct Canvas {
    /// Lines of both fields, also while only one of them is decoded.
    pub(super) planes: Planes,
    /// Macroblocks of the current frame or field that are done.
    pub(super) done: Vec<bool>,
    /// Row of macroblocks at the top.
    first_row: usize,
}

impl Canvas {
    pub(super) fn new(sequence: &Sequence, has_samples: bool) -> Self {
        let (columns, rows) = (sequence.columns(), sequence.rows());
        let (width, height) = sequence.chroma_size();
        let plane = if has_samples {
            Plane::new
        } else {
            Plane::without_samples
        };
        let chroma = plane(columns * width, rows * height);
        Self {
            planes: [plane(columns * MACROBLOCK, rows * MACROBLOCK), chroma.clone(), chroma],
            done: Vec::new(),
            first_row: 0,
        }
    }

    /// A reference of the same size of which nothing is known.
    pub(super) fn shaded(&self, shade: Shade) -> Self {
        Self {
            planes: self.planes.each_ref().map(|plane| plane.shaded(shade)),
            done: Vec::new(),
            first_row: 0,
        }
    }

    /// Where the samples of a plane and the macroblocks of a row of a frame lie, nowhere below the last row.
    fn ranges(&self, row: usize, columns: usize) -> ([Range<usize>; 3], Range<usize>) {
        let rows = self.done.len() / columns;
        let part = |length: usize| {
            let size = length / rows.max(1);
            (row * size).min(length)..((row + 1) * size).min(length)
        };
        (
            self.planes.each_ref().map(|plane| part(plane.samples.len())),
            part(self.done.len()),
        )
    }

    /// A copy of a row of macroblocks of a frame.
    pub(super) fn row(&self, row: usize, columns: usize) -> Self {
        let (samples, done) = self.ranges(row, columns);
        let plane = |index: usize| {
            let Plane {
                samples: all, width, ..
            } = &self.planes[index];
            let samples = all[samples[index].clone()].to_vec();
            Plane {
                height: samples.len() / width,
                width: *width,
                samples,
            }
        };
        Self {
            planes: std::array::from_fn(plane),
            done: self.done[done].to_vec(),
            first_row: row,
        }
    }

    /// Puts a row back.
    pub(super) fn put_row(&mut self, row: &Self, columns: usize) {
        let (samples, done) = self.ranges(row.first_row, columns);
        for ((to, from), samples) in self.planes.iter_mut().zip(&row.planes).zip(samples) {
            to.samples[samples].copy_from_slice(&from.samples);
        }
        self.done[done].copy_from_slice(&row.done);
    }

    /// Takes what is missing from the reference before.
    pub(super) fn conceal(&mut self, past: &Planes, columns: usize, lines: Lines) {
        let (first, step) = lines.layout();
        for (index, _) in self.done.iter().enumerate().filter(|(_, is_done)| !**is_done) {
            let (column, row) = (index % columns, index / columns);
            for (to, from) in self.planes.iter_mut().zip(past) {
                let width = to.width / columns;
                let height = to.height * columns / (self.done.len() * step);
                for line in row * height..(row + 1) * height {
                    let start = (line * step + first) * to.width + column * width;
                    to.samples[start..start + width].copy_from_slice(&from.samples[start..start + width]);
                }
            }
        }
    }
}

pub(super) struct SliceDecoder<'d> {
    pub(super) tables: &'d Tables,
    pub(super) sequence: &'d Sequence,
    pub(super) picture: &'d Picture,
    /// Past and future one.
    pub(super) references: [Option<&'d Planes>; 2],
    /// The field decoded into the canvas before is a reference as well.
    pub(super) is_second_field: bool,
    /// Without them the slices are only read.
    pub(super) has_samples: bool,
    /// Nothing of a slice with a fault counts as decoded.
    pub(super) distrusts_faults: bool,
}

/// What macroblocks of a slice leave to the next one.
struct State {
    scale: i32,
    dc: [i32; 3],
    predictors: [Predictors; 2],
    /// Directions of the last macroblock, which skipped ones of bidirectional pictures repeat.
    directions: [bool; 2],
}

struct Macroblock {
    flags: u8,
    motions: [Option<Motion>; 2],
}

impl SliceDecoder<'_> {
    const fn is_frame(&self) -> bool {
        matches!(self.picture.lines, Lines::Frame)
    }

    /// The row of macroblocks in which a slice begins; `position` is the last byte of its start code.
    pub(super) fn row(&self, position: u8, bits: &mut BitReader<'_>) -> usize {
        let row = usize::from(position) - 1;
        if self.sequence.height > MAX_SIMPLE_HEIGHT {
            row + ((bits.read(SLICE_EXTENSION_BITS) as usize) << 7)
        } else {
            row
        }
    }

    /// Decodes one slice behind the number of its row.
    pub(super) fn decode(&self, canvas: &mut Canvas, row: usize, bits: &mut BitReader<'_>) -> Result<(), Fault> {
        let columns = self.sequence.columns();
        let mut state = State {
            scale: self.read_scale(bits)?,
            dc: [0; 3],
            predictors: [[[0; 2]; 2]; 2],
            directions: [false; 2],
        };
        self.reset_dc(&mut state);
        while bits.flag() {
            bits.skip(8);
        }
        // slices of MPEG-2 stay in their row
        let below = canvas.first_row * columns + canvas.done.len();
        let end = if self.sequence.is_mpeg1 {
            below
        } else {
            below.min((row + 1) * columns)
        };
        let mut next = row * columns;
        let result = self.macroblocks(canvas, &mut state, bits, &mut next, end);
        if result.is_err() && self.distrusts_faults {
            let start = row * columns;
            let behind = canvas.done.iter_mut().skip(start - canvas.first_row * columns);
            behind.take(next + 1 - start).for_each(|done| *done = false);
        }
        result
    }

    /// Decodes the macroblocks of a slice from `next` on, which then is the one that could not be read.
    fn macroblocks(
        &self,
        canvas: &mut Canvas,
        state: &mut State,
        bits: &mut BitReader<'_>,
        next: &mut usize,
        end: usize,
    ) -> Result<(), Fault> {
        let mut is_first = true;
        loop {
            let skipped = self.read_increment(bits)?;
            if *next + skipped >= end {
                return Err("address of a macroblock");
            }
            if !is_first {
                for index in *next..*next + skipped {
                    self.skip(canvas, state, index)?;
                }
            }
            is_first = false;
            *next += skipped;
            self.macroblock(canvas, state, bits, *next)?;
            *next += 1;
            if bits.is_overread() {
                return Err("end of a slice inside a macroblock");
            }
            if bits.peek(END_ZEROS) == 0 {
                break;
            }
        }
        if bits.is_rest_zero() {
            Ok(())
        } else {
            Err("zeros inside a slice")
        }
    }

    fn read_scale(&self, bits: &mut BitReader<'_>) -> Result<i32, Fault> {
        match self.picture.scale(bits.read(QUANTIZER_BITS)) {
            0 => Err("quantizer"),
            scale => Ok(scale),
        }
    }

    fn read_increment(&self, bits: &mut BitReader<'_>) -> Result<usize, Fault> {
        let mut skipped = 0;
        loop {
            match self.tables.increments.read(bits).ok_or("address increment")? {
                tables::ESCAPE_INCREMENT => skipped += usize::from(tables::ESCAPE_INCREMENT),
                tables::STUFFING_INCREMENT if self.sequence.is_mpeg1 => {}
                tables::STUFFING_INCREMENT => return Err("address increment"),
                rest => return Ok(skipped + usize::from(rest)),
            }
        }
    }

    const fn reset_dc(&self, state: &mut State) {
        // the middle grey, in steps of the precision of DC coefficients
        state.dc = [1024 >> self.picture.dc_shift; 3];
    }

    fn mark(&self, canvas: &mut Canvas, index: usize) -> Result<(), Fault> {
        match canvas.done.get_mut(index - canvas.first_row * self.sequence.columns()) {
            Some(done) if !*done => {
                *done = true;
                Ok(())
            }
            _ => Err("macroblock coded twice"),
        }
    }

    fn skip(&self, canvas: &mut Canvas, state: &mut State, index: usize) -> Result<(), Fault> {
        self.mark(canvas, index)?;
        self.reset_dc(state);
        let from_same_field = self.picture.lines == Lines::Bottom;
        let motions = match self.picture.kind {
            Kind::Intra => return Err("skipped macroblock of an intra picture"),
            Kind::Predicted => {
                state.predictors = [[[0; 2]; 2]; 2];
                [Some(Motion::whole([0; 2], from_same_field)), None]
            }
            Kind::Bidirectional if state.directions == [false; 2] => {
                return Err("skipped macroblock behind an intra one");
            }
            Kind::Bidirectional => std::array::from_fn(|direction| {
                let vector = state.predictors[direction][0];
                state.directions[direction].then(|| Motion::whole(vector, from_same_field))
            }),
        };
        self.predict(canvas, index, &motions)
    }

    fn macroblock(
        &self,
        canvas: &mut Canvas,
        state: &mut State,
        bits: &mut BitReader<'_>,
        index: usize,
    ) -> Result<(), Fault> {
        self.mark(canvas, index)?;
        let kind = self.picture.kind;
        let flags = self.tables.types[kind as usize]
            .read(bits)
            .ok_or("type of a macroblock")?;
        let has = |flag: u8| flags & flag != 0;
        let is_intra = has(tables::INTRA);
        let has_shape = has(tables::FORWARD | tables::BACKWARD) && !(self.is_frame() && self.picture.only_frames);
        let shape = if has_shape {
            shape_of(bits.read(2), self.picture).ok_or("kind of motion")?
        } else {
            Shape::Whole
        };
        let may_have_field_blocks = self.is_frame() && !self.picture.only_frames;
        let in_fields = may_have_field_blocks && has(tables::INTRA | tables::PATTERN) && bits.flag();
        if has(tables::QUANTIZER) {
            state.scale = self.read_scale(bits)?;
        }
        let macroblock = Macroblock {
            flags,
            motions: self.read_motions(state, bits, flags, shape)?,
        };
        let pattern = self.read_pattern(bits, flags)?;
        if is_intra {
            state.directions = [false; 2];
        } else {
            self.reset_dc(state);
            state.directions = macroblock.motions.map(|motion| motion.is_some());
            self.predict(canvas, index, &macroblock.motions)?;
        }
        self.blocks(
            canvas,
            state,
            bits,
            index,
            pattern,
            in_fields,
            macroblock.flags & tables::INTRA != 0,
        )
    }

    fn read_motions(
        &self,
        state: &mut State,
        bits: &mut BitReader<'_>,
        flags: u8,
        shape: Shape,
    ) -> Result<[Option<Motion>; 2], Fault> {
        let mut motions = [None; 2];
        if flags & tables::INTRA != 0 {
            if self.picture.has_concealment_vectors {
                let reader = &self.tables.vectors;
                reader.read(bits, Shape::Whole, self.picture, 0, &mut state.predictors[0])?;
                if !bits.flag() {
                    return Err("marker bit behind a concealment vector");
                }
            } else {
                state.predictors = [[[0; 2]; 2]; 2];
            }
            return Ok(motions);
        }
        for (direction, flag) in [tables::FORWARD, tables::BACKWARD].into_iter().enumerate() {
            if flags & flag != 0 {
                let predictors = &mut state.predictors[direction];
                let motion = self
                    .tables
                    .vectors
                    .read(bits, shape, self.picture, direction, predictors)?;
                motions[direction] = Some(motion);
            }
        }
        if motions.iter().all(Option::is_none) {
            // only predicted pictures have such macroblocks
            state.predictors = [[[0; 2]; 2]; 2];
            motions[0] = Some(Motion::whole([0; 2], self.picture.lines == Lines::Bottom));
        }
        Ok(motions)
    }

    /// Coded blocks, the first one in the highest of twelve bits.
    fn read_pattern(&self, bits: &mut BitReader<'_>, flags: u8) -> Result<u16, Fault> {
        const ALL: u16 = 0xFFF;
        if flags & tables::INTRA != 0 {
            return Ok(ALL);
        }
        if flags & tables::PATTERN == 0 {
            return Ok(0);
        }
        let first = u16::from(self.tables.patterns.read(bits).ok_or("coded blocks of a macroblock")?) << 6;
        match self.sequence.chroma {
            Chroma::Yuv422 => Ok(first | (bits.read(2) as u16) << 4),
            Chroma::Yuv444 => Ok(first | bits.read(6) as u16),
            _ if first == 0 => Err("coded blocks of a macroblock"),
            _ => Ok(first),
        }
    }

    fn predict(&self, canvas: &mut Canvas, index: usize, motions: &[Option<Motion>; 2]) -> Result<(), Fault> {
        if !self.has_samples {
            let is_from_first = self.is_second_field && self.picture.kind == Kind::Predicted;
            let first_field = is_from_first.then_some(&canvas.planes);
            for (direction, _) in motions.iter().enumerate().filter(|(_, motion)| motion.is_some()) {
                self.reference(direction, first_field)?;
            }
            return Ok(());
        }
        let columns = self.sequence.columns();
        let (column, row) = (index % columns, index / columns);
        let place = (column * MACROBLOCK, row * MACROBLOCK);
        let row = row - canvas.first_row;
        let (first, step) = self.picture.lines.layout();
        let (luma_size, chroma_size) = ((MACROBLOCK, MACROBLOCK), self.sequence.chroma_size());
        if self.is_second_field && self.picture.kind == Kind::Predicted {
            // the first field lies between the lines that are written
            let mut prediction = Prediction::EMPTY;
            let [u, v] = &mut prediction.chroma;
            let outputs = [(&mut prediction.luma, luma_size), (u, chroma_size), (v, chroma_size)]
                .map(|(samples, (stride, _))| Output { samples, stride });
            self.predict_into(outputs, Some(&canvas.planes), motions, place)?;
            let [u, v] = &prediction.chroma;
            let samples = [(&prediction.luma, luma_size), (u, chroma_size), (v, chroma_size)];
            for (plane, (samples, (width, height))) in canvas.planes.iter_mut().zip(samples) {
                let place = (column * width, row * height * step + first);
                put_lines(plane, place, step, width, &samples[..width * height]);
            }
            return Ok(());
        }
        let [luma, u, v] = &mut canvas.planes;
        let outputs = [(luma, luma_size), (u, chroma_size), (v, chroma_size)].map(|(plane, (width, height))| Output {
            samples: &mut plane.samples[(row * height * step + first) * plane.width + column * width..],
            stride: step * plane.width,
        });
        self.predict_into(outputs, None, motions, place)
    }

    /// The reference for a direction; the second field of the very first frame only has the first one.
    fn reference<'p>(&'p self, direction: usize, first_field: Option<&'p Planes>) -> Result<&'p Planes, Fault> {
        self.references[direction].or(first_field).ok_or(MISSING_REFERENCE)
    }

    fn predict_into(
        &self,
        outputs: [Output<'_>; 3],
        first_field: Option<&Planes>,
        motions: &[Option<Motion>; 2],
        place: (usize, usize),
    ) -> Result<(), Fault> {
        let mut predictor = Predictor {
            sequence: self.sequence,
            picture: self.picture,
            outputs,
        };
        let mut averages = false;
        for (direction, motion) in motions.iter().enumerate() {
            let Some(motion) = motion else { continue };
            let reference = Reference {
                planes: self.reference(direction, first_field)?,
                first_field,
            };
            predictor.predict(&reference, motion, direction, place, averages);
            averages = true;
        }
        Ok(())
    }

    fn blocks(
        &self,
        canvas: &mut Canvas,
        state: &mut State,
        bits: &mut BitReader<'_>,
        index: usize,
        pattern: u16,
        in_fields: bool,
        is_intra: bool,
    ) -> Result<(), Fault> {
        const LUMA_BLOCKS: usize = 4;
        let columns = self.sequence.columns();
        let (column, row) = (index % columns, index / columns - canvas.first_row);
        let (first, step) = self.picture.lines.layout();
        let (chroma_width, chroma_height) = self.sequence.chroma_size();
        let count = LUMA_BLOCKS + 2 * chroma_width * chroma_height / 64;
        for block in (0..count).filter(|block| pattern >> (BLOCKS - 1 - block) & 1 != 0) {
            // which plane, and which of its blocks from left to right and from top to bottom
            let (plane, x, y) = if block < LUMA_BLOCKS {
                (0, block % 2, block / 2)
            } else {
                let block = block - LUMA_BLOCKS;
                (1 + block % 2, block / 4, block / 2 % 2)
            };
            let coding = Coding {
                picture: self.picture,
                is_mpeg1: self.sequence.is_mpeg1,
                scale: state.scale,
                matrix: &self.sequence.matrices[usize::from(!is_intra) + if plane > 0 { 2 } else { 0 }],
            };
            if !self.has_samples {
                let predictor = is_intra.then_some(&mut state.dc[plane]);
                self.tables.blocks.skip(bits, &coding, plane == 0, predictor)?;
                continue;
            }
            let mut samples = [0; 64];
            if is_intra {
                let predictor = &mut state.dc[plane];
                self.tables
                    .blocks
                    .read_intra(bits, &coding, plane == 0, predictor, &mut samples)?;
            } else {
                self.tables.blocks.read_inter(bits, &coding, &mut samples)?;
            }
            transform::inverse(&mut samples);
            let (width, height) = if plane == 0 {
                (MACROBLOCK, MACROBLOCK)
            } else {
                (chroma_width, chroma_height)
            };
            let has_fields = in_fields && height == MACROBLOCK;
            let line = if has_fields { y } else { 8 * y };
            let place = (column * width + 8 * x, (row * height + line) * step + first);
            let step = if has_fields { 2 } else { step };
            if is_intra {
                put_block(&mut canvas.planes[plane], place, step, &samples);
            } else {
                add_block(&mut canvas.planes[plane], place, step, &samples);
            }
        }
        Ok(())
    }
}
