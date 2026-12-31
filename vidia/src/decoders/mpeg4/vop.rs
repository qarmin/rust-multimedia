//! Decoding the macroblocks of one picture.

use super::{
    block::{BLOCKS, BlockReader, Edge, IntraMode, IntraNeighbours, LUMA_BLOCKS, Neighbour},
    compensation::{Precision, predict},
    gmc::Warp,
    header::{Layer, Refusal, Vop, VopKind},
    motion::{Distances, Motion, MotionNeighbours, Shape, Vector, VectorReader},
    tables,
};
use crate::decoders::common::{
    blocks::{
        bits::{BitReader, CodeTable},
        picture::{MACROBLOCK, Plane, Prediction, add_block, put_block, put_prediction},
        transform,
    },
    interrupt,
};

pub(super) const INTER_WITH_QUANTIZER: u8 = 1;
pub(super) const INTER_WITH_FOUR_VECTORS: u8 = 2;
pub(super) const INTRA: u8 = 3;
pub(super) const INTRA_WITH_QUANTIZER: u8 = 4;
pub(super) const STUFFING: u8 = 5;
#[cfg(feature = "h263")]
pub(super) const INTER_WITH_FOUR_VECTORS_AND_QUANTIZER: u8 = 6;
/// Stuffing up to the next whole byte, and a few bytes that some encoders add.
pub(super) const MAX_UNREAD_BYTES: usize = 8;

/// Whether something was not read behind the last macroblock. Zeros, with which Xvid fills up small key pictures, are
/// nothing: no macroblock can be read from them, so what was wiped inside of a picture is found before its end.
fn has_surplus(bits: &BitReader<'_>) -> bool {
    if bits.remaining() / 8 <= MAX_UNREAD_BYTES {
        return false;
    }
    let mut padding = bits.clone();
    padding.skip(8 - padding.position() as u32 % 8);
    !padding.is_rest_zero()
}

pub(super) type Fault = &'static str;

/// All macroblocks are there.
const SURPLUS: Fault = "data behind the last macroblock";

/// Bits up to the end of a picture, `None` when it was not read up to its last macroblock.
pub(super) fn end_of_picture(result: Result<(), Fault>, bits: &BitReader<'_>) -> Option<usize> {
    matches!(result, Ok(()) | Err(SURPLUS)).then(|| bits.position())
}

pub(super) fn check_rest(bits: &BitReader<'_>) -> Result<(), Fault> {
    if has_surplus(bits) { Err(SURPLUS) } else { Ok(()) }
}

pub(super) struct Tables {
    pub(super) blocks: BlockReader,
    pub(super) vectors: VectorReader,
    pub(super) intra_macroblocks: CodeTable<(u8, u8)>,
    pub(super) inter_macroblocks: CodeTable<(u8, u8)>,
    /// With the types that H.263 adds for its deblocking filter.
    #[cfg(feature = "h263")]
    pub(super) extended_macroblocks: CodeTable<(u8, u8)>,
    pub(super) luma_patterns: CodeTable<u8>,
}

impl Tables {
    pub(super) fn new() -> Self {
        Self {
            blocks: BlockReader::new(),
            vectors: VectorReader::new(),
            intra_macroblocks: CodeTable::new(tables::INTRA_MACROBLOCKS),
            inter_macroblocks: CodeTable::new(tables::INTER_MACROBLOCKS),
            #[cfg(feature = "h263")]
            extended_macroblocks: CodeTable::new(
                tables::INTER_MACROBLOCKS
                    .into_iter()
                    .chain(tables::FOUR_VECTORS_WITH_QUANTIZER),
            ),
            luma_patterns: CodeTable::new(tables::LUMA_PATTERNS),
        }
    }
}

pub(super) struct Picture {
    pub(super) planes: [Plane; 3],
    pub(super) motions: Vec<Motion>,
    /// Macroblocks that are the same as in the picture before, which bidirectional pictures then repeat as well.
    pub(super) skipped: Vec<bool>,
}

impl Picture {
    fn new(layer: &Layer, has_samples: bool) -> Self {
        let (columns, rows) = (layer.columns(), layer.rows());
        let new = if has_samples {
            Plane::new
        } else {
            Plane::without_samples
        };
        let plane = |size: usize| new(columns * size, rows * size);
        Self {
            planes: [plane(MACROBLOCK), plane(MACROBLOCK / 2), plane(MACROBLOCK / 2)],
            motions: vec![Motion::default(); columns * rows],
            skipped: vec![false; columns * rows],
        }
    }
}

/// Pictures that another one is predicted from.
#[derive(Clone, Copy, Default)]
pub(super) struct References<'p> {
    pub(super) past: Option<&'p Picture>,
    pub(super) future: Option<&'p Picture>,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Status {
    /// Number of the video packet, zero before the macroblock is decoded.
    pub(super) packet: u32,
    is_intra: bool,
    pub(super) quantizer: u8,
}

/// How one macroblock is predicted.
pub(super) enum Source {
    Global,
    /// From the past and from the future reference.
    Vectors([Option<Motion>; 2]),
}

pub(super) struct Residual {
    /// Coded blocks, the first one in the highest of six bits.
    pub(super) pattern: u8,
    pub(super) in_fields: bool,
}

pub(super) struct Decoding<'d> {
    pub(super) tables: &'d Tables,
    pub(super) layer: &'d Layer,
    pub(super) vop: &'d Vop,
    references: References<'d>,
    distances: Distances,
    warp: Option<Warp>,
    pub(super) bits: BitReader<'d>,
    pub(super) picture: Picture,
    pub(super) states: Vec<Status>,
    /// Blocks are only read when it is false.
    has_samples: bool,
    edges: Vec<[Edge; BLOCKS]>,
    pub(super) packet: u32,
    /// First macroblock of the packet.
    packet_start: usize,
    pub(super) quantizer: i32,
    /// Vectors of the macroblock before, for each direction and field; only bidirectional pictures use them.
    predictors: [[Vector; 2]; 2],
}

/// Decodes a picture as far as possible and leaves the reader there. The rest of a damaged one is taken from the past reference.
pub(super) fn decode(
    tables: &Tables,
    layer: &Layer,
    vop: &Vop,
    references: References<'_>,
    distances: Distances,
    bits: &mut BitReader<'_>,
    has_samples: bool,
) -> (Picture, Result<(), Fault>) {
    let count = layer.columns() * layer.rows();
    let sprite = layer.sprite.filter(|_| vop.kind == VopKind::Sprite);
    let mut decoding = Decoding {
        tables,
        layer,
        vop,
        references,
        distances,
        warp: sprite.map(|sprite| Warp::new(layer, sprite, &vop.warping)),
        bits: bits.clone(),
        picture: Picture::new(layer, has_samples),
        states: vec![Status::default(); count],
        has_samples,
        edges: vec![[Edge::default(); BLOCKS]; if has_samples { count } else { 0 }],
        packet: 1,
        packet_start: 0,
        quantizer: vop.quantizer as i32,
        predictors: [[[0; 2]; 2]; 2],
    };
    let result = if layer.is_partitioned && vop.kind != VopKind::Bidirectional {
        decoding.run_partitioned()
    } else {
        decoding.run()
    };
    if result.is_err() && has_samples {
        decoding.conceal();
    }
    bits.skip((decoding.bits.position() - bits.position()) as u32);
    (decoding.picture, result)
}

impl Decoding<'_> {
    fn run(&mut self) -> Result<(), Fault> {
        for index in 0..self.states.len() {
            if self.layer.has_resync_markers && index > 0 && index >= self.packet_start && self.skip_marker() {
                self.start_packet(index)?;
            }
            let place = (index % self.layer.columns(), index / self.layer.columns());
            if place.0 == 0 {
                if interrupt::requested() {
                    return Err(interrupt::STOPPED);
                }
                self.predictors = Default::default();
            }
            self.states[index] = Status {
                packet: self.packet,
                is_intra: false,
                quantizer: 0,
            };
            match self.vop.kind {
                VopKind::Bidirectional => self.bidirectional(index, place)?,
                _ => self.macroblock(index, place)?,
            }
            if self.bits.is_overread() {
                return Err("end of the picture before its last macroblock");
            }
        }
        self.finish()
    }

    pub(super) fn finish(&self) -> Result<(), Fault> {
        check_rest(&self.bits)
    }

    fn conceal(&mut self) {
        let Some(past) = self.references.past else {
            return;
        };
        let missing = self.states.iter().enumerate().filter(|(_, state)| state.packet == 0);
        for (index, _) in missing {
            let (column, row) = (index % self.layer.columns(), index / self.layer.columns());
            for (plane, (to, from)) in self.picture.planes.iter_mut().zip(&past.planes).enumerate() {
                let size = if plane == 0 { MACROBLOCK } else { MACROBLOCK / 2 };
                for line in row * size..(row + 1) * size {
                    let start = line * to.width + column * size;
                    to.samples[start..start + size].copy_from_slice(&from.samples[start..start + size]);
                }
            }
        }
    }

    /// Moves behind a resynchronization marker if one follows, stuffing included.
    pub(super) fn skip_marker(&mut self) -> bool {
        let stuffing = 8 - (self.bits.position() % 8) as u32;
        if self.bits.peek(stuffing) != (1 << (stuffing - 1)) - 1 {
            return false;
        }
        let mut behind = self.bits.clone();
        behind.skip(stuffing);
        let is_marker = behind.read(self.vop.marker_zeros() + 1) == 1;
        if is_marker {
            self.bits = behind;
        }
        is_marker
    }

    pub(super) fn start_packet(&mut self, index: usize) -> Result<(), Fault> {
        let header = self.vop.parse_packet(&mut self.bits, self.layer);
        let (first, quantizer) = header.map_err(|refusal| match refusal {
            Refusal::Malformed(what) | Refusal::Unsupported(what) => what,
        })?;
        // macroblocks without any data, which belong to the packet before
        let omitted = |at: usize| self.references.future.is_some_and(|future| future.skipped[at]);
        if first < index || !(index..first).all(omitted) {
            return Err("macroblock number of a video packet");
        }
        self.packet_start = first;
        self.packet += 1;
        self.quantizer = quantizer as i32;
        self.predictors = Default::default();
        Ok(())
    }

    fn change_quantizer(&mut self, change: i32) {
        let largest = (1 << self.layer.quantizer_bits) - 1;
        self.quantizer = (self.quantizer + change).clamp(1, largest);
    }

    /// Index of a macroblock beside this one if it is in the picture and in the same video packet.
    fn neighbour(&self, (column, row): (usize, usize), right: isize, down: isize) -> Option<usize> {
        let column = column
            .checked_add_signed(right)
            .filter(|&column| column < self.layer.columns())?;
        let index = row.checked_add_signed(down)? * self.layer.columns() + column;
        (self.states[index].packet == self.packet).then_some(index)
    }

    /// A macroblock of any picture but a bidirectional one.
    fn macroblock(&mut self, index: usize, place: (usize, usize)) -> Result<(), Fault> {
        let is_inter_picture = self.vop.kind != VopKind::Intra;
        let (kind, chroma_pattern) = loop {
            if is_inter_picture && self.bits.flag() {
                self.skip_macroblock(index, place)?;
                return Ok(());
            }
            let codes = if is_inter_picture {
                &self.tables.inter_macroblocks
            } else {
                &self.tables.intra_macroblocks
            };
            let (kind, pattern) = codes.read(&mut self.bits).ok_or("type of a macroblock")?;
            if kind != STUFFING {
                break (kind, pattern);
            }
            if self.layer.has_resync_markers && self.skip_marker() {
                self.start_packet(index)?;
                self.states[index].packet = self.packet;
            }
        };
        if kind == INTRA || kind == INTRA_WITH_QUANTIZER {
            return self.intra(index, place, kind == INTRA_WITH_QUANTIZER, chroma_pattern);
        }
        let has_one_vector = kind != INTER_WITH_FOUR_VECTORS;
        let is_global = self.vop.kind == VopKind::Sprite && has_one_vector && self.bits.flag();
        let luma = self
            .tables
            .luma_patterns
            .read(&mut self.bits)
            .ok_or("coded blocks of a macroblock")?;
        let pattern = (15 - luma) << 2 | chroma_pattern;
        if kind == INTER_WITH_QUANTIZER {
            self.read_quantizer_change();
        }
        let in_fields = self.layer.interlaced && pattern != 0 && self.bits.flag();
        let has_field_vectors = self.layer.interlaced && has_one_vector && !is_global && self.bits.flag();
        let source = if is_global {
            self.picture.motions[index] = self.global_motion(place);
            Source::Global
        } else {
            let shape = if has_field_vectors {
                Shape::Fields([self.bits.flag(), self.bits.flag()])
            } else if has_one_vector {
                Shape::Whole
            } else {
                Shape::Quarters
            };
            let motion = self.read_motion(shape, place)?;
            self.picture.motions[index] = motion;
            Source::Vectors([Some(motion), None])
        };
        self.reconstruct(place, &source, &Residual { pattern, in_fields })
    }

    pub(super) fn global_motion(&self, place: (usize, usize)) -> Motion {
        let range = self.vop.forward_range;
        Motion::whole(self.warp.as_ref().map_or([0; 2], |warp| warp.mean_vector(place, range)))
    }

    fn skip_macroblock(&mut self, index: usize, place: (usize, usize)) -> Result<(), Fault> {
        let source = if self.vop.kind == VopKind::Sprite {
            self.picture.motions[index] = self.global_motion(place);
            Source::Global
        } else {
            self.picture.skipped[index] = true;
            Source::Vectors([Some(Motion::default()), None])
        };
        self.reconstruct(
            place,
            &source,
            &Residual {
                pattern: 0,
                in_fields: false,
            },
        )
    }

    pub(super) fn read_quantizer_change(&mut self) {
        let change = match self.bits.read(2) {
            0 => -1,
            1 => -2,
            2 => 1,
            _ => 2,
        };
        self.change_quantizer(change);
    }

    pub(super) fn read_motion(&mut self, shape: Shape, place: (usize, usize)) -> Result<Motion, Fault> {
        let motion_at = |right, down| Some(self.picture.motions[self.neighbour(place, right, down)?]);
        let neighbours = MotionNeighbours {
            left: motion_at(-1, 0),
            above: motion_at(0, -1),
            above_right: motion_at(1, -1),
        };
        let (reader, range) = (&self.tables.vectors, self.vop.forward_range);
        let mut vectors = [[0; 2]; 4];
        match shape {
            Shape::Whole => {
                let predicted = neighbours.predict(0, &vectors);
                vectors = [reader.read(&mut self.bits, predicted, range)?; 4];
            }
            Shape::Quarters => {
                for block in 0..LUMA_BLOCKS {
                    let predicted = neighbours.predict(block, &vectors);
                    vectors[block] = reader.read(&mut self.bits, predicted, range)?;
                }
            }
            Shape::Fields(_) => {
                let [x, y] = neighbours.predict(0, &vectors);
                for vector in vectors.iter_mut().take(2) {
                    *vector = reader.read(&mut self.bits, [x, y / 2], range)?;
                }
            }
        }
        Ok(Motion { shape, vectors })
    }

    fn intra(
        &mut self,
        index: usize,
        place: (usize, usize),
        changes_quantizer: bool,
        chroma_pattern: u8,
    ) -> Result<(), Fault> {
        let predicts_ac = self.bits.flag();
        let luma = self
            .tables
            .luma_patterns
            .read(&mut self.bits)
            .ok_or("coded blocks of a macroblock")?;
        let pattern = luma << 2 | chroma_pattern;
        let has_dc_codes = (self.quantizer as u32) < self.vop.dc_threshold;
        if changes_quantizer {
            self.read_quantizer_change();
        }
        let in_fields = self.layer.interlaced && self.bits.flag();
        let mode = IntraMode {
            quantizer: self.quantizer,
            has_dc_codes,
            known_dc: None,
            predicts_ac,
            alternate_scan: self.vop.alternate_scan,
        };
        self.intra_blocks((index, place), pattern, in_fields, mode, None)
    }

    /// `differences` are those of the DC coefficients if they were read before.
    pub(super) fn intra_blocks(
        &mut self,
        (index, place): (usize, (usize, usize)),
        pattern: u8,
        in_fields: bool,
        mut mode: IntraMode,
        differences: Option<&[i32; BLOCKS]>,
    ) -> Result<(), Fault> {
        if !self.has_samples {
            for block in 0..BLOCKS {
                let is_coded = pattern >> (BLOCKS - 1 - block) & 1 != 0;
                mode.known_dc = differences.map(|differences| differences[block]);
                let reader = &self.tables.blocks;
                reader.skip_intra(&mut self.bits, mode, (block < LUMA_BLOCKS, is_coded))?;
            }
            return Ok(());
        }
        self.states[index].is_intra = true;
        self.states[index].quantizer = self.quantizer as u8;
        let [left, above_left, above] = [(-1, 0), (-1, -1), (0, -1)].map(|(right, down)| {
            self.neighbour(place, right, down)
                .filter(|&at| self.states[at].is_intra)
        });
        for block in 0..BLOCKS {
            let edge = |at: Option<usize>, block: usize| -> Neighbour<'_> {
                at.map(|at| (&self.edges[at][block], i32::from(self.states[at].quantizer)))
            };
            let own = Some(index);
            let neighbours = match block {
                0 => [edge(left, 1), edge(above_left, 3), edge(above, 2)],
                1 => [edge(own, 0), edge(above, 2), edge(above, 3)],
                2 => [edge(left, 3), edge(left, 1), edge(own, 0)],
                3 => [edge(own, 2), edge(own, 0), edge(own, 1)],
                _ => [edge(left, block), edge(above_left, block), edge(above, block)],
            };
            let [left, above_left, above] = neighbours;
            let neighbours = IntraNeighbours {
                left,
                above_left,
                above,
            };
            let is_coded = pattern >> (BLOCKS - 1 - block) & 1 != 0;
            let mut samples = [0; 64];
            let kind = (block < LUMA_BLOCKS, is_coded);
            mode.known_dc = differences.map(|differences| differences[block]);
            let reader = &self.tables.blocks;
            let edge = reader.read_intra(&mut self.bits, self.layer, mode, kind, &neighbours, &mut samples)?;
            self.edges[index][block] = edge;
            transform::inverse(&mut samples);
            let (plane, at, step) = block_place(block, place, in_fields);
            put_block(&mut self.picture.planes[plane], at, step, &samples);
        }
        Ok(())
    }

    pub(super) fn reconstruct(
        &mut self,
        place: (usize, usize),
        source: &Source,
        residual: &Residual,
    ) -> Result<(), Fault> {
        const MISSING: Fault = "picture without the one it is predicted from";
        let uses = match source {
            Source::Global => [true, false],
            Source::Vectors(motions) => motions.each_ref().map(Option::is_some),
        };
        let References { past, future } = self.references;
        if uses[0] && past.is_none() || uses[1] && future.is_none() {
            return Err(MISSING);
        }
        if !self.has_samples {
            for _ in 0..residual.pattern.count_ones() {
                self.tables.blocks.skip_inter(&mut self.bits)?;
            }
            return Ok(());
        }
        match source {
            Source::Global => {
                let (Some(warp), Some(past)) = (&self.warp, self.references.past) else {
                    return Err(MISSING);
                };
                let mut prediction = Prediction::EMPTY;
                warp.predict(&past.planes, place, self.vop.round_down, &mut prediction);
                let (x, y) = (place.0 * MACROBLOCK, place.1 * MACROBLOCK);
                let [luma, chroma @ ..] = &mut self.picture.planes;
                put_prediction(luma, (x, y), MACROBLOCK, &prediction.luma);
                for (plane, samples) in chroma.iter_mut().zip(&prediction.chroma) {
                    let size = MACROBLOCK / 2;
                    put_prediction(plane, (x / 2, y / 2), size, &samples[..size * size]);
                }
            }
            Source::Vectors(motions) => {
                let precision = Precision {
                    quarter_sample: self.layer.quarter_sample,
                    round_down: self.vop.round_down,
                };
                let mut averages = false;
                for (motion, reference) in motions.iter().zip([self.references.past, self.references.future]) {
                    if let Some(motion) = motion {
                        let planes = &reference.ok_or(MISSING)?.planes;
                        predict(planes, motion, precision, place, averages, &mut self.picture.planes);
                        averages = true;
                    }
                }
            }
        }
        for block in 0..BLOCKS {
            if residual.pattern >> (BLOCKS - 1 - block) & 1 == 0 {
                continue;
            }
            let mut samples = [0; 64];
            let scan = self.vop.alternate_scan;
            let reader = &self.tables.blocks;
            reader.read_inter(&mut self.bits, self.layer, self.quantizer, scan, &mut samples)?;
            transform::inverse(&mut samples);
            let (plane, at, step) = block_place(block, place, residual.in_fields);
            add_block(&mut self.picture.planes[plane], at, step, &samples);
        }
        Ok(())
    }

    fn bidirectional(&mut self, index: usize, place: (usize, usize)) -> Result<(), Fault> {
        const DIRECT: u32 = 0;
        const INTERPOLATED: u32 = 1;
        const BACKWARD: u32 = 2;
        const FORWARD: u32 = 3;
        let future = self
            .references
            .future
            .ok_or("bidirectional picture without a future one")?;
        let mut residual = Residual {
            pattern: 0,
            in_fields: false,
        };
        if future.skipped[index] {
            let source = Source::Vectors([Some(Motion::default()), None]);
            return self.reconstruct(place, &source, &residual);
        }
        let future = &future.motions[index];
        if self.bits.flag() {
            let motions = self.distances.direct(future, [0; 2], self.layer);
            return self.reconstruct(place, &Source::Vectors(motions.map(Some)), &residual);
        }
        let has_pattern = !self.bits.flag();
        let kind = (0..4)
            .find(|_| self.bits.flag())
            .ok_or("type of a bidirectional macroblock")?;
        if has_pattern {
            residual.pattern = self.bits.read(6) as u8;
        }
        if kind != DIRECT && residual.pattern != 0 && self.bits.flag() {
            let change = if self.bits.flag() { 2 } else { -2 };
            self.change_quantizer(change);
        }
        residual.in_fields = self.layer.interlaced && residual.pattern != 0 && self.bits.flag();
        let motions = if kind == DIRECT {
            let difference = self.tables.vectors.read(&mut self.bits, [0; 2], 1)?;
            self.distances.direct(future, difference, self.layer).map(Some)
        } else {
            let uses = [
                matches!(kind, INTERPOLATED | FORWARD),
                matches!(kind, INTERPOLATED | BACKWARD),
            ];
            let mut shapes = [Shape::Whole; 2];
            if self.layer.interlaced && self.bits.flag() {
                for (shape, _) in shapes.iter_mut().zip(uses).filter(|(_, is_used)| *is_used) {
                    *shape = Shape::Fields([self.bits.flag(), self.bits.flag()]);
                }
            }
            let ranges = [self.vop.forward_range, self.vop.backward_range];
            let mut motions = [None; 2];
            for direction in 0..2 {
                if uses[direction] {
                    motions[direction] = Some(self.read_directed(shapes[direction], direction, ranges[direction])?);
                }
            }
            motions
        };
        self.reconstruct(place, &Source::Vectors(motions), &residual)
    }

    /// Vectors of a bidirectional picture, which are predicted from those of the macroblock before.
    fn read_directed(&mut self, shape: Shape, direction: usize, range: u32) -> Result<Motion, Fault> {
        let reader = &self.tables.vectors;
        let predictors = &mut self.predictors[direction];
        if shape == Shape::Whole {
            let vector = reader.read(&mut self.bits, predictors[0], range)?;
            *predictors = [vector; 2];
            return Ok(Motion::whole(vector));
        }
        let mut vectors = [[0; 2]; 4];
        for (vector, predictor) in vectors.iter_mut().zip(predictors) {
            let [x, y] = *predictor;
            *vector = reader.read(&mut self.bits, [x, y / 2], range)?;
            *predictor = [vector[0], vector[1] * 2];
        }
        Ok(Motion { shape, vectors })
    }
}

/// Plane, position and distance of the lines of a block.
pub(super) const fn block_place(
    block: usize,
    (column, row): (usize, usize),
    in_fields: bool,
) -> (usize, (usize, usize), usize) {
    const SIZE: usize = MACROBLOCK / 2;
    if block >= LUMA_BLOCKS {
        return (block - LUMA_BLOCKS + 1, (column * SIZE, row * SIZE), 1);
    }
    let x = column * MACROBLOCK + block % 2 * SIZE;
    if in_fields {
        (0, (x, row * MACROBLOCK + block / 2), 2)
    } else {
        (0, (x, row * MACROBLOCK + block / 2 * SIZE), 1)
    }
}
