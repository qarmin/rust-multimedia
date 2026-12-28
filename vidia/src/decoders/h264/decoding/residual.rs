//! Reads the coefficients of a macroblock, scaled and in the order of the transforms.

use super::{
    canvas::{Info, Kind},
    slice::SliceDecoder,
};
use crate::decoders::{
    common::media::Chroma,
    h264::{
        entropy::{BlockKind, Coded, Entropy},
        picture::{Coefficient, Sample},
        scaling::{LARGE_SCANS, SMALL_SCANS, Shift, step},
        tables::small::{FIELD_4X4, ZIGZAG_4X4},
        transform,
    },
};

/// Coefficients of one plane, block after block, and which blocks have any. Blocks count row by row.
#[derive(Clone)]
#[repr(align(32))]
pub(super) struct Coefficients<C> {
    pub(super) values: [C; 256],
    pub(super) filled: u16,
    /// Blocks that have only the first coefficient.
    pub(super) only_dc: u16,
}

impl<C: Coefficient> Coefficients<C> {
    pub(super) fn new() -> Self {
        Self {
            values: [C::default(); 256],
            filled: 0,
            only_dc: 0,
        }
    }
}

/// Numbers of coefficients around and inside of a macroblock, with the row above first and the column to the left first.
struct Counts {
    grid: [[u8; 5]; 5],
    /// By rows of blocks.
    has_left: [bool; 4],
    has_above: bool,
    /// What blocks outside of the picture count as.
    outside: u8,
}

impl Counts {
    #[inline(always)]
    fn around(&self, x: usize, y: usize) -> Coded {
        Coded {
            counts: [self.grid[y + 1][x], self.grid[y][x + 1]],
            is_available: [x > 0 || self.has_left[y], y > 0 || self.has_above],
        }
    }
}

/// How the coefficients of a plane are scaled.
#[derive(Clone, Copy)]
struct Scaling {
    list: usize,
    quantiser: usize,
}

impl<S: Sample, E: Entropy> SliceDecoder<'_, S, E> {
    pub(super) fn read_residual(&mut self, info: &mut Info) {
        self.keeps_levels = self.bypasses_transform || self.is_requantised(info.kind);
        self.read_luma(info, 0);
        match self.slice.shape.chroma {
            Chroma::Monochrome => {}
            Chroma::Yuv444 => {
                self.read_luma(info, 1);
                self.read_luma(info, 2);
            }
            _ => self.read_chroma(info),
        }
    }

    #[inline(always)]
    fn load_counts(&self, info: &Info, plane: usize, (columns, rows): (usize, usize)) -> Counts {
        let absent = self.canvas.infos.len() - 1;
        let outside = u8::from(E::IS_ARITHMETIC && info.kind.is_intra());
        let mut grid = [[0; 5]; 5];
        let hides_inter = self.slice.hides_inter_counts && info.kind.is_intra();
        let counts_for = |index: usize| index != absent && (!hides_inter || self.canvas.infos[index].kind.is_intra());
        let mut has_left = [false; 4];
        let has_above = counts_for(self.near.above);
        let above = &self.canvas.infos[self.near.above].counts[plane];
        for column in 0..columns {
            grid[0][column + 1] = if has_above {
                above[4 * (rows - 1) + column]
            } else {
                outside
            };
        }
        for row in 0..rows {
            let side = if rows == 2 {
                self.near.left_chroma[row]
            } else {
                self.near.left[row]
            };
            let left = &self.canvas.infos[side.macroblock].counts[plane];
            has_left[row] = counts_for(side.macroblock);
            grid[row + 1][0] = if has_left[row] {
                left[4 * side.row + columns - 1]
            } else {
                outside
            };
        }
        Counts {
            grid,
            has_left,
            has_above,
            outside,
        }
    }

    /// Whether the DC values of the neighbours on their own are not all zero.
    fn dc_around(&self, info: &Info, plane: usize) -> Coded {
        let absent = self.canvas.infos.len() - 1;
        let counts = [self.near.left[0].macroblock, self.near.above].map(|index| {
            if index == absent {
                u8::from(info.kind.is_intra())
            } else {
                self.canvas.infos[index].dc >> plane & 1
            }
        });
        Coded {
            counts,
            is_available: [true; 2],
        }
    }

    /// Clause 7.3.5.3.1, for luma and for planes that are coded like it.
    fn read_luma(&mut self, info: &mut Info, plane: usize) {
        let is_whole = info.kind == Kind::IntraWhole;
        if info.luma_pattern == 0 && !is_whole {
            return;
        }
        let scaling = Scaling {
            // planes that are coded on their own count as luma everywhere but here
            list: plane + self.slice.header.colour_plane as usize + if info.kind.is_intra() { 0 } else { 3 },
            quantiser: self.quantiser_of(plane),
        };
        let mut counts = self.load_counts(info, plane, (4, 4));
        if is_whole {
            self.read_whole_dc(info, plane, &counts, scaling);
        }
        for quarter in 0..4 {
            if info.luma_pattern >> quarter & 1 == 0 {
                continue;
            }
            let (x, y) = (quarter % 2 * 2, quarter / 2 * 2);
            if info.has_large_transform {
                self.read_large(plane, (x, y), &mut counts, scaling);
                continue;
            }
            for part in 0..4 {
                let (x, y) = (x + part % 2, y + part / 2);
                let kind = if is_whole { BlockKind::LumaAc } else { BlockKind::Luma };
                let count = self
                    .entropy
                    .block(kind, plane, self.is_field, counts.around(x, y), &mut self.levels);
                if count > 0 {
                    counts.grid[y + 1][x + 1] = count as u8;
                    self.place_small(plane, y * 4 + x, count, is_whole, scaling);
                }
            }
        }
        for row in 0..4 {
            info.counts[plane][row * 4..row * 4 + 4].copy_from_slice(&counts.grid[row + 1][1..]);
        }
        if plane == 0 {
            info.coded = self.coefficients[plane].filled;
        }
    }

    /// Scales what was read last, `is_ac` when it begins behind the first coefficient.
    #[inline(always)]
    fn place_small(&mut self, plane: usize, block: usize, count: usize, is_ac: bool, scaling: Scaling) {
        if !self.slice.has_samples {
            return;
        }
        let scan = &SMALL_SCANS[usize::from(self.is_field)];
        let target = &mut self.coefficients[plane];
        let values = &mut target.values.as_chunks_mut::<16>().0[block];
        let first = usize::from(is_ac);
        let levels = self.levels.places.iter().zip(&self.levels.values).take(count);
        target.filled |= 1 << block;
        target.only_dc &= !(1 << block);
        if self.keeps_levels {
            for (&place, &value) in levels {
                values[usize::from(scan[(usize::from(place) + first) % 16])] = Coefficient::new(value);
            }
            return;
        }
        let scales = &self.slice.set.scales.small[scaling.list][step(scaling.quantiser)];
        let shift = Shift::new(scaling.quantiser, Shift::SMALL);
        if !is_ac && count == 1 && self.levels.places[0] == 0 {
            target.only_dc |= 1 << block;
        }
        for (&place, &value) in levels {
            let place = usize::from(scan[(usize::from(place) + first) % 16]) % 16;
            values[place] = Coefficient::new(shift.apply(value, scales[place]));
        }
    }

    fn read_large(&mut self, plane: usize, (x, y): (usize, usize), counts: &mut Counts, scaling: Scaling) {
        let first_block = y * 4 + x;
        if !E::IS_ARITHMETIC {
            // the coefficients take turns in four blocks
            for part in 0..4 {
                let (x, y) = (x + part % 2, y + part / 2);
                let around = counts.around(x, y);
                let count = self
                    .entropy
                    .block(BlockKind::Luma, plane, self.is_field, around, &mut self.levels);
                counts.grid[y + 1][x + 1] = count as u8;
                self.place_large(plane, first_block, count, (4, part), scaling);
            }
            return;
        }
        let mut around = counts.around(x, y);
        if self.has_flags_of_large {
            // only blocks of the same size count
            let is_other = |index: usize| {
                let neighbour = &self.canvas.infos[index];
                let is_known = index != self.canvas.infos.len() - 1;
                is_known && !neighbour.has_large_transform && neighbour.kind != Kind::Raw
            };
            // old versions of x264 take the others for blocks outside of the picture
            let of_other = if self.slice.follows_old_encoder {
                counts.outside
            } else {
                0
            };
            if x == 0 && is_other(self.near.left[y].macroblock) {
                around.counts[0] = of_other;
            }
            if y == 0 && is_other(self.near.above) {
                around.counts[1] = of_other;
            }
        }
        let count = self
            .entropy
            .block(BlockKind::Large, plane, self.is_field, around, &mut self.levels);
        for row in y..y + 2 {
            counts.grid[row + 1][x + 1..x + 3].fill(count as u8);
        }
        self.place_large(plane, first_block, count, (1, 0), scaling);
    }

    /// `step` and `first` tell which coefficients of the block the levels are.
    #[inline(always)]
    fn place_large(
        &mut self,
        plane: usize,
        first_block: usize,
        count: usize,
        (stride, first): (usize, usize),
        scaling: Scaling,
    ) {
        /// The four blocks of 4x4 samples in one of 8x8.
        const BLOCKS: u16 = 0b11_0011;
        if count == 0 || !self.slice.has_samples {
            return;
        }
        let scan = &LARGE_SCANS[usize::from(self.is_field)];
        let target = &mut self.coefficients[plane];
        let quarter = first_block / 8 * 2 + first_block % 4 / 2;
        let values = &mut target.values.as_chunks_mut::<64>().0[quarter];
        target.filled |= BLOCKS << first_block;
        let list = scaling.list % 3 * 2 + scaling.list / 3;
        let scales = &self.slice.set.scales.large[list][step(scaling.quantiser)];
        let shift = Shift::new(scaling.quantiser, Shift::LARGE);
        for (&place, &value) in self.levels.places.iter().zip(&self.levels.values).take(count) {
            let place = usize::from(scan[(usize::from(place) * stride + first) % 64]) % 64;
            values[place] = Coefficient::new(if self.keeps_levels {
                value
            } else {
                shift.apply(value, scales[place])
            });
        }
    }

    /// Clause 8.5.10.
    fn read_whole_dc(&mut self, info: &mut Info, plane: usize, counts: &Counts, scaling: Scaling) {
        let coded = if E::IS_ARITHMETIC {
            self.dc_around(info, plane)
        } else {
            counts.around(0, 0)
        };
        let count = self
            .entropy
            .block(BlockKind::LumaDc, plane, self.is_field, coded, &mut self.levels);
        if count == 0 {
            return;
        }
        info.dc |= 1 << plane;
        let scan = if self.is_field { &FIELD_4X4 } else { &ZIGZAG_4X4 };
        let mut values = [0; 16];
        for (&place, &value) in self.levels.places.iter().zip(&self.levels.values).take(count) {
            values[usize::from(scan[usize::from(place) % 16])] = value;
        }
        if !self.keeps_levels {
            transform::whole_dc(&mut values);
            let scale = self.slice.set.scales.small[scaling.list][step(scaling.quantiser)][0];
            let shift = Shift::new(scaling.quantiser, Shift::LARGE);
            values = values.map(|value| shift.apply(value, scale));
        }
        self.place_dc(plane, &values);
    }

    fn place_dc(&mut self, plane: usize, values: &[i32]) {
        if !self.slice.has_samples {
            return;
        }
        let target = &mut self.coefficients[plane];
        for (block, &value) in values.iter().enumerate().filter(|(_, value)| **value != 0) {
            target.values[block * 16] = Coefficient::new(value);
            target.filled |= 1 << block;
            target.only_dc |= 1 << block;
        }
    }

    /// Chroma of 4:2:0 and 4:2:2, whose blocks count row by row with two in a row.
    fn read_chroma(&mut self, info: &mut Info) {
        if info.chroma_pattern == 0 {
            return;
        }
        let rows = self.slice.shape.block(1).1 / 4;
        for plane in 1..3 {
            self.read_chroma_dc(info, plane, rows);
        }
        if info.chroma_pattern < 2 {
            return;
        }
        for plane in 1..3 {
            let mut counts = self.load_counts(info, plane, (2, rows));
            let scaling = Scaling {
                list: plane + if info.kind.is_intra() { 0 } else { 3 },
                quantiser: self.quantiser_of(plane),
            };
            for block in 0..2 * rows {
                let (x, y) = (block % 2, block / 2);
                let around = counts.around(x, y);
                let count = self
                    .entropy
                    .block(BlockKind::ChromaAc, plane, self.is_field, around, &mut self.levels);
                if count > 0 {
                    counts.grid[y + 1][x + 1] = count as u8;
                    self.place_small(plane, block, count, true, scaling);
                }
            }
            for row in 0..rows {
                info.counts[plane][row * 4..row * 4 + 2].copy_from_slice(&counts.grid[row + 1][1..3]);
            }
        }
    }

    /// Clause 8.5.11.
    fn read_chroma_dc(&mut self, info: &mut Info, plane: usize, rows: usize) {
        /// Places of the coefficients, two in a row, equations 8-304 and 8-305.
        static PLACES: [[u8; 8]; 2] = [[0, 1, 2, 3, 0, 0, 0, 0], [0, 2, 1, 4, 6, 3, 5, 7]];
        const MORE_FOR_FOUR_ROWS: usize = 3;
        const FRACTION: u32 = 5;
        let kind = BlockKind::ChromaDc { count: 2 * rows as u8 };
        let coded = self.dc_around(info, plane);
        let count = self.entropy.block(kind, plane, self.is_field, coded, &mut self.levels);
        if count == 0 {
            return;
        }
        info.dc |= 1 << plane;
        let places = &PLACES[usize::from(rows == 4)];
        let mut values = [0; 8];
        for (&place, &value) in self.levels.places.iter().zip(&self.levels.values).take(count) {
            values[usize::from(places[usize::from(place) % 8])] = value;
        }
        if !self.keeps_levels {
            transform::chroma_dc(&mut values, rows);
            let list = plane + if info.kind.is_intra() { 0 } else { 3 };
            let scales = &self.slice.set.scales.small[list];
            let quantiser = self.quantiser_of(plane);
            if rows == 2 {
                let scale = scales[step(quantiser)][0];
                values = values.map(|value| (value.wrapping_mul(scale) << (quantiser / 6)) >> FRACTION);
            } else {
                let quantiser = quantiser + MORE_FOR_FOUR_ROWS;
                let shift = Shift::new(quantiser, Shift::LARGE);
                values = values.map(|value| shift.apply(value, scales[step(quantiser)][0]));
            }
        }
        self.place_dc(plane, &values[..2 * rows]);
    }
}
