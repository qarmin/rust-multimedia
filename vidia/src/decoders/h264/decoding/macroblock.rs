//! Macroblocks, clauses 7.3.5 and 7.4.5.

use super::{
    canvas::{BLOCKS, Differences, Info, Kind, RAW_COUNT},
    partitions::{PARTITIONS_B, PARTITIONS_P},
    slice::SliceDecoder,
};
use crate::decoders::{
    common::{Shade, media::Chroma},
    h264::{
        entropy::{Entropy, TypeContexts},
        fault::{Fault, Result},
        picture::{Motion, Sample, UNUSED, Vector},
        prediction::intra::Whole,
        transform,
    },
};

const WRONG_TYPE: Fault = Fault::Invalid("H.264 type of a macroblock");
const WRONG_QUANTISER: Fault = Fault::Invalid("H.264 quantiser of a macroblock");
const LOST_VECTOR: Fault = Fault::Invalid("H.264 motion vector");
/// `mb_type` in I slices, table 7-11.
const RAW_TYPE: u32 = 25;
/// In P slices, table 7-13; the second kind of four parts has only the first reference.
const QUARTERS_P: u32 = 3;
const QUARTERS_P_FIRST: u32 = 4;
/// In B slices, table 7-14.
const DIRECT_B: u32 = 0;
const QUARTERS_B: u32 = 22;

impl<S: Sample, E: Entropy> SliceDecoder<'_, S, E> {
    pub(super) fn decode_skipped(&mut self) {
        let lists = self.lists();
        self.load_motion(lists);
        let mut info = self.new_info(Kind::Skipped);
        info.quantisers = self.filter_quantisers(self.quantiser);
        if self.is_b {
            info.direct = 0b1111;
            self.apply_direct();
        } else {
            if self.slice.has_samples {
                let vector = self.skipped_vector();
                self.grids[0].fill((0, 0), (BLOCKS, BLOCKS), 0, vector);
            }
            self.references = [[0; 4], [UNUSED; 4]];
        }
        if let Some(shade) = self.slice.shade {
            self.fill(shade);
        } else {
            self.store_motion();
            self.predict_inter();
        }
        if self.is_requantised(info.kind) {
            self.requantise();
        }
        self.had_delta = false;
        self.store(info, &Differences::default());
    }

    /// Shows samples and motion that no prediction makes.
    fn fill(&mut self, shade: Shade) {
        const FAR: Vector = Vector::new(256, 128);
        let (sample, vector) = match shade {
            Shade::Dark => (0, Vector::new(0, 0)),
            Shade::Bright => (self.slice.largest, FAR),
        };
        self.grids[0].fill((0, 0), (BLOCKS, BLOCKS), 0, vector);
        self.references = [[0; 4], [UNUSED; 4]];
        self.store_motion();
        for plane in 0..self.slice.shape.planes() {
            let (width, height) = self.slice.shape.block(plane);
            let (start, stride) = self.origin(plane);
            for row in self.band.samples[start..].chunks_mut(stride).take(height) {
                row[..width].fill(S::new(sample));
            }
        }
    }

    /// Takes the motion of the whole macroblock from its neighbours and from another picture.
    fn apply_direct(&mut self) {
        let direct = self.direct_motion();
        self.references = direct.indices;
        if !self.slice.has_samples {
            return;
        }
        for (grid, vectors) in self.grids.iter_mut().zip(&direct.vectors) {
            for (y, row) in vectors.as_chunks::<BLOCKS>().0.iter().enumerate() {
                for (x, &vector) in row.iter().enumerate() {
                    // the indices are only looked at by neighbours, from the band
                    grid.fill((x, y), (1, 1), UNUSED, vector);
                }
            }
        }
    }

    fn type_contexts(&self) -> TypeContexts {
        let mut contexts = TypeContexts::default();
        if E::IS_ARITHMETIC {
            for index in [self.near.left[0].macroblock, self.near.above] {
                let kind = self.canvas.infos[index].kind;
                if kind == Kind::Absent {
                    continue;
                }
                contexts.intra += usize::from(!matches!(kind, Kind::IntraSmall | Kind::IntraLarge));
                contexts.bidirectional += usize::from(!matches!(kind, Kind::Skipped | Kind::Direct));
            }
        }
        contexts
    }

    pub(super) fn decode_macroblock(&mut self) -> Result<()> {
        let kind = self.slice.header.kind;
        let contexts = self.type_contexts();
        let number = self.entropy.macroblock_type(kind, contexts)?;
        self.entropy.check()?;
        match number.checked_sub(kind.first_intra_type()) {
            Some(RAW_TYPE) => self.decode_raw(),
            Some(number) if number > RAW_TYPE => Err(WRONG_TYPE),
            Some(number) => self.decode_intra(number, Kind::IntraSmall),
            None if kind.is_intra() => self.decode_intra(0, Kind::IntraSwitching),
            None => self.decode_inter(number),
        }
    }

    /// Clause 7.3.5 for samples that are coded as they are.
    fn decode_raw(&mut self) -> Result<()> {
        let bit_depth = self.slice.shape.bit_depth;
        let (data, position) = self.entropy.raw();
        let planes = self.slice.shape.planes();
        let mut position = position;
        let mut bits =
            crate::decoders::common::bit_reader::BitReader::new(data.get(position / 8..).unwrap_or_default());
        for plane in 0..planes {
            let (width, height) = self.slice.shape.block(plane);
            position += width * height * bit_depth as usize;
            if !self.slice.has_samples {
                continue;
            }
            let (start, stride) = self.origin(plane);
            for row in self.band.samples[start..].chunks_mut(stride).take(height) {
                for sample in &mut row[..width] {
                    *sample = S::new(bits.read(bit_depth) as i32);
                }
            }
        }
        self.entropy.resume(position);
        self.entropy.check()?;
        let mut info = self.new_info(Kind::Raw);
        info.quantisers = self.filter_quantisers(0);
        info.luma_pattern = 0b1111;
        info.chroma_pattern = 2;
        info.dc = 0b111;
        info.coded = u16::MAX;
        info.counts = [[RAW_COUNT; 16]; 3];
        self.had_delta = false;
        self.finish_intra(info);
        Ok(())
    }

    fn finish_intra(&mut self, info: Info) {
        if !self.slice.header.kind.is_intra() || self.band.motion[self.motion_index()].is_used() || self.place.is_paired
        {
            let at = self.motion_index();
            self.band.motion[at] = Motion {
                is_field: self.place.is_field,
                ..Motion::INTRA
            };
        }
        self.store(info, &Differences::default());
    }

    /// `number` is that of an I slice, where zero stands for blocks of 4x4 samples of the kind `small`.
    fn decode_intra(&mut self, number: u32, small: Kind) -> Result<()> {
        let mut info = self.new_info(small);
        let mut whole = None;
        if number == 0 {
            if self.slice.set.transform_8x8 && self.read_large_flag() {
                info.kind = Kind::IntraLarge;
                info.has_large_transform = true;
            }
            self.read_modes(&mut info)?;
        } else {
            const PREDICTIONS: [Whole; 4] = [Whole::Vertical, Whole::Horizontal, Whole::Dc, Whole::Plane];
            const WITH_LUMA: u32 = 12;
            let number = number - 1;
            info.kind = Kind::IntraWhole;
            info.luma_pattern = if number >= WITH_LUMA { 0b1111 } else { 0 };
            info.chroma_pattern = (number / 4 % 3) as u8;
            whole = Some(PREDICTIONS[number as usize % 4]);
        }
        let has_chroma = matches!(self.slice.shape.chroma, Chroma::Yuv420 | Chroma::Yuv422);
        if has_chroma {
            info.chroma_mode = self.read_chroma_mode()?;
        }
        if whole.is_none() {
            self.read_pattern(&mut info)?;
        }
        self.entropy.check()?;
        self.clear_filled();
        if whole.is_some() || info.luma_pattern | info.chroma_pattern != 0 {
            self.read_delta()?;
            self.read_residual(&mut info);
            self.entropy.check()?;
        } else {
            self.had_delta = false;
        }
        info.quantisers = self.filter_quantisers(self.quantiser);
        self.predict_intra(&info, whole)?;
        self.finish_intra(info);
        Ok(())
    }

    fn decode_inter(&mut self, number: u32) -> Result<()> {
        let mut info = self.new_info(Kind::Inter);
        let lists = self.lists();
        self.load_motion(lists);
        if E::IS_ARITHMETIC {
            self.load_differences(lists);
        }
        let mut allows_large = true;
        match (self.is_b, number) {
            (true, DIRECT_B) => {
                info.kind = Kind::Direct;
                info.direct = 0b1111;
                self.apply_direct();
                allows_large = self.slice.set.sequence.direct_8x8;
            }
            (true, QUARTERS_B) | (false, QUARTERS_P) => {
                allows_large = self.read_quarters(&mut info, self.is_b, true)?;
            }
            (false, QUARTERS_P_FIRST) => allows_large = self.read_quarters(&mut info, false, false)?,
            (true, _) => self.read_partitions(PARTITIONS_B[number as usize - 1])?,
            (false, _) => self.read_partitions(PARTITIONS_P[number as usize])?,
        }
        if self.is_far {
            return Err(LOST_VECTOR);
        }
        self.read_pattern(&mut info)?;
        if info.luma_pattern != 0 && self.slice.set.transform_8x8 && allows_large {
            info.has_large_transform = self.read_large_flag();
        }
        self.entropy.check()?;
        self.store_motion();
        self.clear_filled();
        if info.luma_pattern | info.chroma_pattern != 0 {
            self.read_delta()?;
            self.read_residual(&mut info);
            self.entropy.check()?;
        } else {
            self.had_delta = false;
        }
        info.quantisers = self.filter_quantisers(self.quantiser);
        self.predict_inter();
        if self.is_requantised(info.kind) {
            self.requantise();
        } else {
            self.add_residual(&info);
        }
        let differences = if E::IS_ARITHMETIC {
            self.differences()
        } else {
            Differences::default()
        };
        self.store(info, &differences);
        Ok(())
    }

    fn read_large_flag(&mut self) -> bool {
        let has_large = |index: usize| usize::from(self.canvas.infos[index].has_large_transform);
        let context = has_large(self.near.left[0].macroblock) + has_large(self.near.above);
        self.entropy.has_large_transform(context)
    }

    fn read_chroma_mode(&mut self) -> Result<u8> {
        let has_mode = |index: usize| usize::from(self.canvas.infos[index].chroma_mode != 0);
        let context = has_mode(self.near.left[0].macroblock) + has_mode(self.near.above);
        self.entropy.chroma_mode(context)
    }

    /// `coded_block_pattern`
    fn read_pattern(&mut self, info: &mut Info) -> Result<()> {
        let has_chroma = matches!(self.slice.shape.chroma, Chroma::Yuv420 | Chroma::Yuv422);
        let (mut luma, mut chroma) = ([0; 2], [0; 2]);
        if E::IS_ARITHMETIC {
            let infos = &self.canvas.infos;
            // a neighbour that is not there counts as one with coefficients
            let pattern = |index: usize| match infos[index].kind {
                Kind::Absent => 0b1111,
                _ => infos[index].luma_pattern,
            };
            let sides = [self.near.left[0], self.near.left[2]];
            for (row, side) in sides.into_iter().enumerate() {
                let bit = pattern(side.macroblock) >> (side.row / 2 * 2 + 1) & 1;
                luma[0] |= bit << (2 * row + 1);
            }
            luma[1] = pattern(self.near.above);
            chroma = [self.near.left[0].macroblock, self.near.above].map(|index| infos[index].chroma_pattern);
        }
        let pattern = self.entropy.pattern(info.kind.is_intra(), has_chroma, luma, chroma)?;
        info.luma_pattern = pattern & 0b1111;
        info.chroma_pattern = pattern >> 4;
        Ok(())
    }

    /// `mb_qp_delta`, equation 7-37.
    fn read_delta(&mut self) -> Result<()> {
        const STEPS: i32 = 52;
        let delta = self.entropy.quantiser_delta(self.had_delta);
        self.had_delta = delta != 0;
        if delta == 0 {
            return Ok(());
        }
        let more = 6 * (self.slice.shape.bit_depth as i32 - 8);
        let range = STEPS + more;
        if !(-range / 2..range / 2).contains(&delta) {
            return Err(WRONG_QUANTISER);
        }
        self.set_quantiser((self.quantiser + delta + STEPS + 2 * more) % range - more);
        Ok(())
    }

    fn clear_filled(&mut self) {
        for coefficients in &mut self.coefficients {
            coefficients.filled = 0;
            coefficients.only_dc = 0;
        }
    }

    /// Adds what was read to the prediction of a macroblock.
    fn add_residual(&mut self, info: &Info) {
        for plane in 0..self.slice.shape.planes() {
            let filled = self.coefficients[plane].filled;
            if filled == 0 {
                continue;
            }
            if plane > 0 && self.slice.shape.chroma != Chroma::Yuv444 {
                self.add_chroma(plane, transform::Accumulation::None);
            } else if info.has_large_transform {
                for quarter in 0..4 {
                    self.add_large(plane, quarter, transform::Accumulation::None);
                }
            } else {
                for block in 0..16 {
                    self.add_small(plane, block, transform::Accumulation::None);
                }
            }
        }
    }

    #[inline(always)]
    pub(super) fn add_small(&mut self, plane: usize, block: usize, accumulation: transform::Accumulation) {
        let coefficients = &self.coefficients[plane];
        if coefficients.filled >> block & 1 == 0 {
            return;
        }
        let is_only_dc = coefficients.only_dc >> block & 1 != 0;
        let (start, stride) = self.origin(plane);
        let start = start + block / BLOCKS * 4 * stride + block % BLOCKS * 4;
        self.add_block(plane, block, is_only_dc, start, stride, accumulation);
    }

    #[inline(always)]
    fn add_block(
        &mut self,
        plane: usize,
        block: usize,
        is_only_dc: bool,
        start: usize,
        stride: usize,
        accumulation: transform::Accumulation,
    ) {
        let largest = self.slice.largest;
        let samples = &mut self.band.samples[start..];
        let values = &mut self.coefficients[plane].values.as_chunks_mut::<16>().0[block];
        if self.bypasses_transform {
            transform::add_plain(values, (4, 4), samples, stride, accumulation, largest);
        } else if is_only_dc {
            transform::add_dc::<S, 4>(values[0], samples, stride, largest);
            values[0] = Default::default();
        } else {
            transform::add_small(values, samples, stride, largest);
        }
    }

    pub(super) fn add_large(&mut self, plane: usize, quarter: usize, accumulation: transform::Accumulation) {
        let first = quarter / 2 * 8 + quarter % 2 * 2;
        if self.coefficients[plane].filled >> first & 1 == 0 {
            return;
        }
        let (start, stride) = self.origin(plane);
        let start = start + quarter / 2 * 8 * stride + quarter % 2 * 8;
        let samples = &mut self.band.samples[start..];
        let values = &mut self.coefficients[plane].values.as_chunks_mut::<64>().0[quarter];
        if self.bypasses_transform {
            transform::add_plain(values, (8, 8), samples, stride, accumulation, self.slice.largest);
        } else {
            transform::add_large(values, samples, stride, self.slice.largest);
        }
    }

    /// The blocks of a plane of 4:2:0 or 4:2:2.
    pub(super) fn add_chroma(&mut self, plane: usize, accumulation: transform::Accumulation) {
        let (width, height) = self.slice.shape.block(plane);
        let (start, stride) = self.origin(plane);
        if self.coefficients[plane].filled == 0 {
            return;
        }
        if self.bypasses_transform && accumulation != transform::Accumulation::None {
            self.add_accumulated(plane, accumulation);
            return;
        }
        for block in 0..width * height / 16 {
            if self.coefficients[plane].filled >> block & 1 != 0 {
                let is_only_dc = self.coefficients[plane].only_dc >> block & 1 != 0;
                let start = start + block / 2 * 4 * stride + block % 2 * 4;
                self.add_block(plane, block, is_only_dc, start, stride, transform::Accumulation::None);
            }
        }
    }

    /// Residuals without transform add up over the whole height or width of a macroblock, clause 8.5.15.
    pub(super) fn add_accumulated(&mut self, plane: usize, accumulation: transform::Accumulation) {
        if self.coefficients[plane].filled == 0 {
            return;
        }
        let (width, height) = self.slice.shape.block(plane);
        let mut whole = [S::Coefficient::default(); 256];
        let blocks = self.coefficients[plane].values.as_chunks_mut::<16>().0;
        for (block, values) in blocks.iter_mut().enumerate().take(width * height / 16) {
            for (index, value) in values.iter_mut().enumerate() {
                let in_row = width / 4;
                let (x, y) = (block % in_row * 4 + index / 4, block / in_row * 4 + index % 4);
                whole[x * height + y] = std::mem::take(value);
            }
        }
        let (start, stride) = self.origin(plane);
        let samples = &mut self.band.samples[start..];
        transform::add_plain(
            &mut whole,
            (width, height),
            samples,
            stride,
            accumulation,
            self.slice.largest,
        );
    }
}
