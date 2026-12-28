//! Decoding the macroblocks of one picture.

use super::{
    Dialect, Header, deblocking,
    intra::{self, Edge, Edges, Prediction},
    quantizer,
};
use crate::decoders::{
    common::{
        blocks::{
            bits::BitReader,
            picture::{MACROBLOCK, Plane, add_block, put_block},
            transform,
        },
        interrupt,
    },
    mpeg4::{
        block::{BLOCKS, LUMA_BLOCKS},
        compensation::{Overlap, Precision, predict, predict_overlapped},
        motion::{Motion, MotionNeighbours, Shape, Vector},
        vop::{
            INTER_WITH_FOUR_VECTORS, INTER_WITH_FOUR_VECTORS_AND_QUANTIZER, INTER_WITH_QUANTIZER, INTRA,
            INTRA_WITH_QUANTIZER, MAX_UNREAD_BYTES, STUFFING, Tables, block_place,
        },
    },
};

/// Zeros in front of the one that ends the start code of a slice or a group of blocks.
const START_CODE_ZEROS: u32 = 16;
const BOTH_CHROMA_BLOCKS: u8 = 3;

type Fault = &'static str;

/// A macroblock that waits for the vectors of the one on its right, which its luma overlaps with.
struct Pending {
    index: usize,
    /// The first macroblock of its slice.
    first: usize,
    /// Differences to the prediction, of the luma blocks that have some.
    differences: [Option<[i32; 64]>; LUMA_BLOCKS],
}

struct Decoding<'d> {
    tables: &'d Tables,
    header: &'d Header,
    past: Option<&'d [Plane; 3]>,
    bits: BitReader<'d>,
    planes: [Plane; 3],
    motions: Vec<Motion>,
    /// The first macroblock behind the last header of a slice or a group; vectors before it do not count.
    first: usize,
    quantizer: i32,
    /// Quantizers of the macroblocks that are coded.
    coded: Vec<Option<u8>>,
    are_intra: Vec<bool>,
    pending: Option<Box<Pending>>,
    /// Intra macroblocks that others are predicted from; empty without that mode.
    edges: Vec<Option<Edges>>,
    /// Blocks are only read when it is false.
    has_samples: bool,
}

/// Decodes a picture as far as possible. The rest of a damaged one is taken from the past one.
pub(super) fn decode(
    tables: &Tables,
    header: &Header,
    dialect: Dialect,
    past: Option<&[Plane; 3]>,
    bits: BitReader<'_>,
    has_samples: bool,
) -> ([Plane; 3], Result<(), Fault>) {
    let (columns, rows) = (header.columns(), header.rows());
    let new = if has_samples {
        Plane::new
    } else {
        Plane::without_samples
    };
    let plane = |size: usize| new(columns * size, rows * size);
    let mut decoding = Decoding {
        tables,
        header,
        past,
        bits,
        planes: [plane(MACROBLOCK), plane(MACROBLOCK / 2), plane(MACROBLOCK / 2)],
        motions: vec![Motion::default(); columns * rows],
        first: 0,
        quantizer: header.quantizer,
        coded: vec![None; columns * rows],
        are_intra: vec![false; columns * rows],
        pending: None,
        edges: vec![None; if header.modes.predicts_intra { columns * rows } else { 0 }],
        has_samples,
    };
    let mut done = 0;
    let result = decoding.run(dialect, &mut done);
    if let Some(pending) = decoding.pending.take() {
        decoding.overlap(&pending, false);
    }
    if let (Err(_), Some(past)) = (&result, past.filter(|_| has_samples)) {
        decoding.conceal(past, done);
    }
    if header.modes.has_deblocking && has_samples {
        let for_chroma = |luma| {
            if header.modes.has_modified_quantizer {
                quantizer::of_chroma(luma)
            } else {
                luma
            }
        };
        decoding.coded[done..].fill(None);
        deblocking::filter(&mut decoding.planes, &decoding.coded, columns, for_chroma);
    }
    (decoding.planes, result)
}

impl Decoding<'_> {
    fn run(&mut self, dialect: Dialect, done: &mut usize) -> Result<(), Fault> {
        let columns = self.header.columns();
        for index in 0..self.motions.len() {
            let place = (index % columns, index / columns);
            if place.0 == 0 && interrupt::requested() {
                return Err(interrupt::STOPPED);
            }
            if let Some(address_bits) = self.header.modes.slice_address_bits {
                self.slice_header(index, address_bits)?;
            } else if place.0 == 0 && place.1 > 0 && dialect == Dialect::Itu {
                self.group_header(place.1)?;
            }
            let previous = self.pending.take();
            if let Err(fault) = self.macroblock(index, place) {
                self.pending = previous;
                return Err(fault);
            }
            if let Some(previous) = previous {
                self.overlap(&previous, true);
            }
            if place.0 + 1 == columns
                && let Some(last) = self.pending.take()
            {
                self.overlap(&last, false);
            }
            if self.bits.is_overread() {
                return Err("end of the picture before its last macroblock");
            }
            *done = index + 1;
        }
        if self.bits.remaining() / 8 > MAX_UNREAD_BYTES {
            return Err("data behind the last macroblock");
        }
        Ok(())
    }

    /// Skips stuffing and a start code if one comes next.
    fn start_code(&mut self) -> bool {
        const MAX_STUFFING: u32 = 7;
        let zeros = self.bits.peek(START_CODE_ZEROS + MAX_STUFFING + 1).leading_zeros() - 8;
        let is_there = (START_CODE_ZEROS..=START_CODE_ZEROS + MAX_STUFFING).contains(&zeros);
        if is_there {
            self.bits.skip(zeros + 1);
        }
        is_there
    }

    /// Reads the header that a slice has in front of its first macroblock, that of the first one in the picture being
    /// shorter.
    fn slice_header(&mut self, index: usize, address_bits: u32) -> Result<(), Fault> {
        const FAULT: Fault = "header of a slice";
        const LONG_ADDRESS: u32 = 11;
        const LONG_ADDRESS_WITH_STREAMS: u32 = 9;
        let is_first = index == 0;
        if !is_first && !self.start_code() {
            return Ok(());
        }
        let has_streams = self.header.has_streams;
        let mut has_markers = self.bits.flag();
        if !is_first && has_streams {
            self.bits.skip(4);
        }
        let address = self.bits.read(address_bits) as usize;
        if !is_first {
            let longest = if has_streams {
                LONG_ADDRESS_WITH_STREAMS
            } else {
                LONG_ADDRESS
            };
            if address_bits > longest {
                has_markers &= self.bits.flag();
            }
            self.quantizer = self.bits.read(5) as i32;
        }
        has_markers &= self.bits.flag();
        if !is_first {
            // number of the picture
            self.bits.skip(2);
        }
        if !has_markers || address != index || self.quantizer == 0 {
            return Err(FAULT);
        }
        self.first = index;
        Ok(())
    }

    /// Reads the header that a group of blocks may have.
    fn group_header(&mut self, row: usize) -> Result<(), Fault> {
        if !self.start_code() {
            return Ok(());
        }
        let number = self.bits.read(5) as usize;
        if self.header.has_streams {
            self.bits.skip(2);
        }
        // number of the picture
        self.bits.skip(2);
        self.quantizer = self.bits.read(5) as i32;
        if number * self.header.group_rows() != row || self.quantizer == 0 {
            return Err("header of a group of blocks");
        }
        self.first = row * self.header.columns();
        Ok(())
    }

    fn conceal(&mut self, past: &[Plane; 3], done: usize) {
        let columns = self.header.columns();
        for index in done..self.motions.len() {
            for (plane, (to, from)) in self.planes.iter_mut().zip(past).enumerate() {
                let size = if plane == 0 { MACROBLOCK } else { MACROBLOCK / 2 };
                for line in index / columns * size..(index / columns + 1) * size {
                    let start = line * to.width + index % columns * size;
                    to.samples[start..start + size].copy_from_slice(&from.samples[start..start + size]);
                }
            }
        }
    }

    fn macroblock(&mut self, index: usize, place: (usize, usize)) -> Result<(), Fault> {
        let (kind, chroma_pattern) = loop {
            if !self.header.is_intra && self.bits.flag() {
                return self.reconstruct(index, place, &Motion::default(), 0);
            }
            let codes = if self.header.is_intra {
                &self.tables.intra_macroblocks
            } else if self.header.modes.has_deblocking || self.header.modes.has_overlap {
                &self.tables.extended_macroblocks
            } else {
                &self.tables.inter_macroblocks
            };
            let (kind, pattern) = codes.read(&mut self.bits).ok_or("type of a macroblock")?;
            if kind != STUFFING {
                break (kind, pattern);
            }
        };
        let is_intra = matches!(kind, INTRA | INTRA_WITH_QUANTIZER);
        let prediction = (is_intra && self.header.modes.predicts_intra).then(|| Prediction::read(&mut self.bits));
        let luma = self.tables.luma_patterns.read(&mut self.bits);
        let luma = luma.ok_or("coded blocks of a macroblock")?;
        let modes = self.header.modes;
        let is_as_in_intra = is_intra || modes.has_alternative_codes && chroma_pattern == BOTH_CHROMA_BLOCKS;
        let pattern = (if is_as_in_intra { luma } else { 15 - luma }) << 2 | chroma_pattern;
        if matches!(
            kind,
            INTER_WITH_QUANTIZER | INTRA_WITH_QUANTIZER | INTER_WITH_FOUR_VECTORS_AND_QUANTIZER
        ) {
            self.quantizer = quantizer::read_change(&mut self.bits, self.quantizer, modes.has_modified_quantizer)?;
        }
        self.coded[index] = Some(self.quantizer as u8);
        self.are_intra[index] = is_intra;
        if let Some(prediction) = prediction {
            return self.predicted_intra(index, place, pattern, prediction);
        }
        if is_intra {
            return self.intra(place, pattern);
        }
        let neighbours = self.neighbours(place);
        let mut vectors = [[0; 2]; 4];
        // ffmpeg writes four of them in pictures without advanced prediction too
        let motion = if matches!(kind, INTER_WITH_FOUR_VECTORS | INTER_WITH_FOUR_VECTORS_AND_QUANTIZER) {
            for block in 0..vectors.len() {
                let predicted = neighbours.predict(block, &vectors);
                vectors[block] = modes.vectors.read(&self.tables.vectors, &mut self.bits, predicted)?;
            }
            Motion {
                shape: Shape::Quarters,
                vectors,
            }
        } else {
            let predicted = neighbours.predict(0, &vectors);
            Motion::whole(modes.vectors.read(&self.tables.vectors, &mut self.bits, predicted)?)
        };
        self.motions[index] = motion;
        self.reconstruct(index, place, &motion, pattern)
    }

    fn neighbours(&self, (column, row): (usize, usize)) -> MotionNeighbours {
        let columns = self.header.columns();
        let index = row * columns + column;
        // the one on the right only counts together with the one above, although a slice may begin with it
        let has_above = index >= self.first + columns;
        let above =
            |right: usize| (has_above && column + right < columns).then(|| self.motions[index - columns + right]);
        MotionNeighbours {
            left: (column > 0 && index > self.first).then(|| self.motions[index - 1]),
            above: above(0),
            above_right: above(1),
        }
    }

    fn intra(&mut self, place: (usize, usize), pattern: u8) -> Result<(), Fault> {
        for block in 0..BLOCKS {
            let samples = self.read_block(block, true, pattern)?;
            if !self.has_samples {
                continue;
            }
            let (plane, at, step) = block_place(block, place, false);
            put_block(&mut self.planes[plane], at, step, &samples);
        }
        Ok(())
    }

    fn predicted_intra(
        &mut self,
        index: usize,
        place: (usize, usize),
        pattern: u8,
        prediction: Prediction,
    ) -> Result<(), Fault> {
        let columns = self.header.columns();
        let left = (place.0 > 0 && index > self.first)
            .then(|| self.edges[index - 1])
            .flatten();
        let above = (index >= self.first + columns)
            .then(|| self.edges[index - columns])
            .flatten();
        let escapes = self.header.codes().escapes;
        let mut own = [Edge::default(); BLOCKS];
        for block in 0..BLOCKS {
            let mut samples = [0; 64];
            if pattern >> (BLOCKS - 1 - block) & 1 != 0 {
                let reader = &self.tables.blocks;
                reader.read_alternative(&mut self.bits, escapes, prediction.scan(), &mut samples)?;
            }
            if !self.has_samples {
                continue;
            }
            let neighbours = intra::neighbours(block, &own, left.as_ref(), above.as_ref());
            own[block] = intra::reconstruct(&mut samples, self.quantizer_of(block), prediction, neighbours);
            transform::inverse(&mut samples);
            let (plane, at, step) = block_place(block, place, false);
            put_block(&mut self.planes[plane], at, step, &samples);
        }
        self.edges[index] = Some(own);
        Ok(())
    }

    fn quantizer_of(&self, block: usize) -> i32 {
        if self.header.modes.has_modified_quantizer && block >= LUMA_BLOCKS {
            quantizer::of_chroma(self.quantizer)
        } else {
            self.quantizer
        }
    }

    fn read_block(&mut self, block: usize, is_intra: bool, pattern: u8) -> Result<[i32; 64], Fault> {
        let mut samples = [0; 64];
        let kind = (is_intra, pattern >> (BLOCKS - 1 - block) & 1 != 0);
        let quantizer = self.quantizer_of(block);
        let reader = &self.tables.blocks;
        reader.read_short(&mut self.bits, kind, quantizer, self.header.codes(), &mut samples)?;
        if self.has_samples {
            transform::inverse(&mut samples);
        }
        Ok(samples)
    }

    fn reconstruct(&mut self, index: usize, place: (usize, usize), motion: &Motion, pattern: u8) -> Result<(), Fault> {
        let past = self.past.ok_or("picture without the one it is predicted from")?;
        if !self.has_samples {
            for block in (0..BLOCKS).filter(|block| pattern >> (BLOCKS - 1 - block) & 1 != 0) {
                self.read_block(block, false, pattern)?;
            }
            return Ok(());
        }
        let precision = Precision {
            quarter_sample: false,
            round_down: self.header.round_down,
        };
        predict(past, motion, precision, place, false, &mut self.planes);
        let has_overlap = self.header.modes.has_overlap;
        let mut differences = [None; LUMA_BLOCKS];
        for block in 0..BLOCKS {
            if pattern >> (BLOCKS - 1 - block) & 1 != 0 {
                let samples = self.read_block(block, false, pattern)?;
                if has_overlap && let Some(difference) = differences.get_mut(block) {
                    *difference = Some(samples);
                    continue;
                }
                let (plane, at, step) = block_place(block, place, false);
                add_block(&mut self.planes[plane], at, step, &samples);
            }
        }
        if has_overlap {
            self.pending = Some(Box::new(Pending {
                index,
                first: self.first,
                differences,
            }));
        }
        Ok(())
    }

    /// Predicts the luma of a macroblock once more, with the vectors of those around it. `has_right` tells whether the
    /// one on the right is in the picture and was read.
    fn overlap(&mut self, pending: &Pending, has_right: bool) {
        let Some([past, ..]) = self.past else { return };
        let columns = self.header.columns();
        let index = pending.index;
        let place = (index % columns, index / columns);
        let has_slices = self.header.modes.slice_address_bits.is_some();
        let own = self.motions[index].vectors;
        // blocks of intra macroblocks and of other slices have no vectors to take
        let around = |is_there: bool, other: usize, block: usize, own: Vector| {
            if is_there && !self.are_intra[other] {
                self.motions[other].vectors[block]
            } else {
                own
            }
        };
        let is_in_slice = |other: usize| !has_slices || other >= pending.first;
        let has_left = place.0 > 0 && is_in_slice(index - 1);
        let has_above = place.1 > 0 && is_in_slice(index - columns);
        let has_right = has_right && (!has_slices || self.first == pending.first);
        let overlaps: [Overlap; LUMA_BLOCKS] = std::array::from_fn(|block| {
            let vector = own[block];
            let (is_right, is_lower) = (block % 2 == 1, block / 2 == 1);
            Overlap {
                own: vector,
                above: if is_lower {
                    own[block - 2]
                } else {
                    around(has_above, index.wrapping_sub(columns), block + 2, vector)
                },
                // the macroblock below never counts, as it is not known yet
                below: if is_lower { vector } else { own[block + 2] },
                left: if is_right {
                    own[block - 1]
                } else {
                    around(has_left, index.wrapping_sub(1), block + 1, vector)
                },
                right: if is_right {
                    around(has_right, index + 1, block - 1, vector)
                } else {
                    own[block + 1]
                },
            }
        });
        for (block, (overlap, difference)) in overlaps.iter().zip(&pending.differences).enumerate() {
            let (plane, at, step) = block_place(block, place, false);
            let out = &mut self.planes[plane];
            predict_overlapped(past, overlap, self.header.round_down, at, out);
            if let Some(difference) = difference {
                add_block(out, at, step, difference);
            }
        }
    }
}

#[cfg(test)]
mod tests;
