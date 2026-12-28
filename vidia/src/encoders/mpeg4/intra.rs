//! Macroblocks coded without another picture.

use crate::encoders::{
    common::blocks::{self, BLOCKS, Block, Event, LUMA_BLOCKS, LevelCoding, NO_PREDICTION, block_origin, put_samples},
    mpeg4::{
        coder::{Canvas, MbInfo, chroma_pattern, events, luma_pattern},
        quant::{dc_scaler, dequantize, rounded},
        tables,
        vlc::{Levels, NOTHING, put_code},
    },
};

/// The DC coefficient that stands for a neighbour that is not there.
const MIDDLE_DC: i32 = 1024;
const LARGEST_DC: i32 = 2047;
const MAX_DC_SIZE: u32 = 12;
const DC_SIZE_WITH_MARKER: u32 = 8;
const INTRA_MB_TYPE: u8 = 3;

/// Levels of the first row and the first column of a block without the first one, from which the blocks after it are predicted.
#[derive(Clone, Copy, Default)]
pub struct Edge {
    row: [i16; 7],
    column: [i16; 7],
}

impl Edge {
    fn of(levels: &Block) -> Self {
        Self {
            row: std::array::from_fn(|index| levels[index + 1] as i16),
            column: std::array::from_fn(|index| levels[(index + 1) * 8] as i16),
        }
    }
}

/// The block that another one is predicted from: of the same macroblock or of the one before or above.
enum Beside {
    Own(usize),
    Other(usize),
}

/// The DC coefficients of a macroblock.
#[derive(Default)]
struct DirectCurrents {
    values: [i16; BLOCKS],
    /// Levels less what is expected.
    differences: [i32; BLOCKS],
    from_above: [bool; BLOCKS],
}

/// One way to code the other coefficients of a macroblock.
struct IntraLevels {
    coded: [Vec<Event>; BLOCKS],
    /// As a decoder has them.
    levels: [Block; BLOCKS],
    edges: [Edge; BLOCKS],
    /// Squared error and weighted bits.
    cost: f64,
}

fn dc_of(info: Option<MbInfo>, block: usize) -> i32 {
    info.filter(|info| info.intra)
        .map_or(MIDDLE_DC, |info| i32::from(info.dc[block]))
}

impl Canvas<'_> {
    /// The DC coefficients of the blocks left of, above left of and above `block`, and the macroblock's own so far.
    fn neighbour_dcs(&self, (column, row): (usize, usize), block: usize, own: &[i16; BLOCKS]) -> [i32; 3] {
        let (c, r) = (column as isize, row as isize);
        let left_mb = self.info(c - 1, r);
        let above_mb = self.info(c, r - 1);
        let corner_mb = self.info(c - 1, r - 1);
        match block {
            0 => [dc_of(left_mb, 1), dc_of(corner_mb, 3), dc_of(above_mb, 2)],
            1 => [i32::from(own[0]), dc_of(above_mb, 2), dc_of(above_mb, 3)],
            2 => [dc_of(left_mb, 3), dc_of(left_mb, 1), i32::from(own[0])],
            3 => [i32::from(own[2]), i32::from(own[0]), i32::from(own[1])],
            _ => [dc_of(left_mb, block), dc_of(corner_mb, block), dc_of(above_mb, block)],
        }
    }

    fn put_dc_difference(&mut self, difference: i32, luma: bool) {
        let size = 32 - difference.unsigned_abs().leading_zeros();
        let table = if luma {
            &tables::LUMA_DC_SIZES[..]
        } else {
            &tables::CHROMA_DC_SIZES[..]
        };
        put_code(&mut self.out, table, size as u8);
        if size > 0 {
            let raw = if difference < 0 {
                difference + (1 << size) - 1
            } else {
                difference
            };
            self.out.put(raw as u32, size);
            if size > DC_SIZE_WITH_MARKER {
                self.out.flag(true);
            }
        }
        debug_assert!(size <= MAX_DC_SIZE);
    }

    /// The DC coefficients and which blocks are predicted from the one above instead of the one on the left.
    fn direct_currents(&self, place: (usize, usize), coefficients: &[Block; BLOCKS]) -> DirectCurrents {
        let mut out = DirectCurrents::default();
        for block in 0..BLOCKS {
            let scaler = dc_scaler(self.quantizer, block < LUMA_BLOCKS);
            let level = rounded(coefficients[block][0], scaler).clamp(0, LARGEST_DC / scaler);
            let [left, corner, above] = self.neighbour_dcs(place, block, &out.values);
            out.from_above[block] = (left - corner).abs() < (corner - above).abs();
            let expected = if out.from_above[block] { above } else { left };
            out.differences[block] = level - rounded(expected, scaler);
            out.values[block] = (level * scaler).clamp(0, LARGEST_DC) as i16;
        }
        out
    }

    /// The levels at the edge of the block that `block` is predicted from.
    fn expected_levels(
        &self,
        (column, row): (usize, usize),
        block: usize,
        from_above: bool,
        own: &[Edge; BLOCKS],
    ) -> Block {
        let mut expected = [0; 64];
        let beside = match (block, from_above) {
            (1, false) | (2, true) => Beside::Own(0),
            (3, true) => Beside::Own(1),
            (3, false) => Beside::Own(2),
            (0, false) => Beside::Other(1),
            (0, true) => Beside::Other(2),
            (1, true) | (2, false) => Beside::Other(3),
            _ => Beside::Other(block),
        };
        let edge = match beside {
            Beside::Own(block) => Some(own[block]),
            Beside::Other(block) => {
                let (c, r) = (column as isize, row as isize);
                let (c, r) = if from_above { (c, r - 1) } else { (c - 1, r) };
                self.info(c, r)
                    .filter(|info| info.intra)
                    .map(|_| self.edges[self.index((c as usize, r as usize))][block])
            }
        };
        if let Some(edge) = edge {
            let (levels, step) = if from_above { (edge.row, 1) } else { (edge.column, 8) };
            for (index, level) in (1..).zip(levels) {
                expected[index * step] = i32::from(level);
            }
        }
        expected
    }

    /// The levels of all blocks, with those at the edges predicted from the blocks around or without.
    fn intra_levels(
        &self,
        place: (usize, usize),
        coefficients: &[Block; BLOCKS],
        from_above: [bool; BLOCKS],
        predicts: bool,
    ) -> IntraLevels {
        let mut out = IntraLevels {
            coded: [const { Vec::new() }; BLOCKS],
            levels: [NOTHING; BLOCKS],
            edges: [Edge::default(); BLOCKS],
            cost: 0.0,
        };
        for block in 0..BLOCKS {
            let (scan, expected) = if predicts {
                let scan = if from_above[block] {
                    &tables::ALTERNATE_HORIZONTAL
                } else {
                    &tables::ALTERNATE_VERTICAL
                };
                (scan, self.expected_levels(place, block, from_above[block], &out.edges))
            } else {
                (&tables::ZIGZAG, NOTHING)
            };
            let coding = Levels {
                book: &self.books.intra,
                quantizer: self.quantizer,
                start: 1,
                scan,
                expected: &expected,
            };
            let written = blocks::choose_levels(&coefficients[block], &coding, self.bit_worth());
            let levels: Block = std::array::from_fn(|at| written[at] + expected[at]);
            let error: i32 = (1..64)
                .map(|at| (coefficients[block][at] - dequantize(levels[at], self.quantizer)).pow(2))
                .sum();
            out.coded[block] = events(&written, 1, scan);
            let bits: u32 = out.coded[block].iter().map(|&event| coding.bits(event)).sum();
            out.cost += f64::from(error) + self.bit_worth() * f64::from(bits);
            out.edges[block] = Edge::of(&levels);
            out.levels[block] = levels;
        }
        out
    }

    pub fn intra_macroblock(&mut self, place: (usize, usize), in_predicted: bool) {
        let coefficients = std::array::from_fn(|block| {
            let (plane, x, y) = block_origin(block, place.0, place.1);
            blocks::forward(&blocks::numbers(&self.source.planes[plane].block(x, y)))
        });
        let dcs = self.direct_currents(place, &coefficients);
        let [apart, predicted] =
            [false, true].map(|predicts| self.intra_levels(place, &coefficients, dcs.from_above, predicts));
        let predicts = predicted.cost < apart.cost;
        let chosen = if predicts { predicted } else { apart };
        let coded = chosen.coded.each_ref().map(|events| !events.is_empty());
        let kind = (INTRA_MB_TYPE, chroma_pattern(coded));
        if in_predicted {
            self.out.flag(false);
            put_code(&mut self.out, &tables::INTER_MACROBLOCKS, kind);
        } else {
            put_code(&mut self.out, &tables::INTRA_MACROBLOCKS, kind);
        }
        self.out.flag(predicts);
        put_code(&mut self.out, &tables::LUMA_PATTERNS, luma_pattern(coded));
        for (block, events) in chosen.coded.iter().enumerate() {
            self.put_dc_difference(dcs.differences[block], block < LUMA_BLOCKS);
            for &event in events {
                self.books.intra.write(&mut self.out, event);
            }
        }
        let rebuilt = std::array::from_fn(|block| {
            let mut dequantized = chosen.levels[block].map(|level| dequantize(level, self.quantizer));
            dequantized[0] = i32::from(dcs.values[block]);
            blocks::rebuild(&NO_PREDICTION, &blocks::inverse(&dequantized))
        });
        put_samples(&mut self.recon, place, &rebuilt);
        let index = self.index(place);
        self.edges[index] = chosen.edges;
        self.infos[index] = MbInfo {
            intra: true,
            dc: dcs.values,
            ..MbInfo::default()
        };
    }
}
