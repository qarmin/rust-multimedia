//! Coefficients of blocks and the prediction of those of intra blocks: sections 8.1.3 and 8.3.7 of the standard.

use super::{
    header::{Parsed, Profile, malformed},
    tables::{CoefficientTable, Tables, scan},
    transform::{Part, Transform},
};
use crate::decoders::common::blocks::{Block, bits::BitReader};

/// Quantizer of a macroblock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Quantizer {
    pub(super) size: i32,
    /// It is half a step larger.
    pub(super) has_half_step: bool,
    pub(super) is_uniform: bool,
}

impl Quantizer {
    const fn double(self) -> i32 {
        2 * self.size + self.has_half_step as i32
    }

    const fn scale(self, level: i32) -> i32 {
        let value = level * self.double();
        if self.is_uniform {
            value
        } else {
            value + level.signum() * self.size
        }
    }

    const fn dc_step(self) -> i32 {
        match self.size {
            ..=2 => 2 * self.size,
            3 | 4 => 8,
            size => size / 2 + 6,
        }
    }

    const fn ac_step(self) -> i32 {
        self.double() - 1
    }
}

/// Lengths of the levels and runs that a picture or slice sends without a code, told by the first one.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct PlainSizes(Option<(u32, u32)>);

impl PlainSizes {
    fn get(&mut self, bits: &mut BitReader<'_>, is_fine: bool) -> (u32, u32) {
        if let Some(sizes) = self.0 {
            return sizes;
        }
        let level = if is_fine {
            match bits.read(3) {
                0 => 8 + bits.read(2),
                short => short,
            }
        } else {
            const LONGEST: u32 = 6;
            2 + (0..LONGEST).find(|_| bits.flag()).unwrap_or(LONGEST)
        };
        let sizes = (level, 3 + bits.read(2));
        self.0 = Some(sizes);
        sizes
    }
}

/// How coefficients of a block are read.
#[derive(Clone, Copy)]
pub(super) struct Coding<'t> {
    pub(super) table: &'t CoefficientTable,
    pub(super) scan: &'t [u8],
    /// Levels may be large, which other codes count for.
    pub(super) is_fine: bool,
}

/// Next run and level, and whether they are the last.
fn read_pair(bits: &mut BitReader<'_>, coding: Coding<'_>, sizes: &mut PlainSizes) -> Parsed<(usize, i32, bool)> {
    let table = coding.table;
    let read_index = |bits: &mut BitReader<'_>| table.codes.read(bits).map(usize::from);
    let Some(index) = read_index(bits) else {
        return malformed("VC-1 coefficient");
    };
    // the code behind all others is the escape
    let mut index = index;
    let (mut more_run, mut more_level) = (false, false);
    if index == table.set.runs.len() {
        more_level = bits.flag();
        more_run = !more_level && bits.flag();
        if !more_level && !more_run {
            let is_last = bits.flag();
            let (level_bits, run_bits) = sizes.get(bits, coding.is_fine);
            let run = bits.read(run_bits) as usize;
            let is_negative = bits.flag();
            let level = bits.read(level_bits) as i32;
            return Ok((run, if is_negative { -level } else { level }, is_last));
        }
        match read_index(bits) {
            Some(second) if second < table.set.runs.len() => index = second,
            _ => return malformed("VC-1 coefficient"),
        }
    }
    let is_last = index >= table.set.first_last;
    let (mut run, mut level) = (table.set.runs[index], table.set.levels[index]);
    if more_level {
        level += table.largest_levels[usize::from(is_last)][usize::from(run)];
    } else if more_run {
        run += table.largest_runs[usize::from(is_last)][usize::from(level)] + 1;
    }
    let level = i32::from(level);
    Ok((usize::from(run), if bits.flag() { -level } else { level }, is_last))
}

/// Reads levels into the part of a block that begins at `offset`, from the place `first` of the scan on.
fn read_levels(
    bits: &mut BitReader<'_>,
    coding: Coding<'_>,
    sizes: &mut PlainSizes,
    (offset, first): (usize, usize),
    block: &mut Block,
) -> Parsed<()> {
    let mut at = first;
    loop {
        let (run, level, is_last) = read_pair(bits, coding, sizes)?;
        at += run;
        let Some(&place) = coding.scan.get(at) else {
            return malformed("VC-1 coefficients of a block");
        };
        block[offset + usize::from(place)] = level;
        at += 1;
        if is_last {
            return Ok(());
        }
        if bits.is_overread() {
            return malformed("end of the data of a VC-1 picture");
        }
    }
}

/// Scans of the parts of inter blocks.
#[derive(Clone, Copy)]
pub(super) struct Scans {
    whole: &'static [u8],
    rows: &'static [u8],
    columns: &'static [u8],
    quarters: &'static [u8],
}

impl Scans {
    pub(super) const fn new(profile: Profile, is_interlaced: bool) -> Self {
        match (profile, is_interlaced) {
            (Profile::Advanced, true) => Self {
                whole: &scan::INTERLACED_8X8,
                rows: &scan::INTERLACED_8X4,
                columns: &scan::INTERLACED_4X8,
                quarters: &scan::INTERLACED_4X4,
            },
            (Profile::Advanced, false) => Self {
                whole: &scan::INTER_8X8,
                rows: &scan::ADVANCED_8X4,
                columns: &scan::ADVANCED_4X8,
                quarters: &scan::INTER_4X4,
            },
            _ => Self {
                whole: &scan::INTER_8X8,
                rows: &scan::SIMPLE_8X4,
                columns: &scan::SIMPLE_4X8,
                quarters: &scan::INTER_4X4,
            },
        }
    }

    const fn of(self, transform: Transform) -> &'static [u8] {
        match transform {
            Transform::Whole => self.whole,
            Transform::Rows => self.rows,
            Transform::Columns => self.columns,
            Transform::Quarters => self.quarters,
        }
    }

    pub(super) const fn whole(self) -> &'static [u8] {
        self.whole
    }
}

/// Reads one part of an inter block and scales its levels.
pub(super) fn read_part(
    bits: &mut BitReader<'_>,
    coding: Coding<'_>,
    sizes: &mut PlainSizes,
    part: Part,
    quantizer: Quantizer,
    block: &mut Block,
) -> Parsed<()> {
    read_levels(bits, coding, sizes, (part.offset, 0), block)?;
    for row in 0..part.height {
        let start = part.offset + row * 8;
        for level in &mut block[start..start + part.width] {
            *level = quantizer.scale(*level);
        }
    }
    Ok(())
}

impl Coding<'_> {
    pub(super) const fn with_scan(self, scans: Scans, transform: Transform) -> Self {
        Self {
            scan: scans.of(transform),
            ..self
        }
    }
}

/// What later intra blocks are predicted from.
#[derive(Debug, Clone, Copy)]
pub(super) struct Edges {
    /// `None` unless the block is intra.
    quantizer: Option<Quantizer>,
    dc: i32,
    row: [i16; 7],
    column: [i16; 7],
}

impl Edges {
    pub(super) const NONE: Self = Self {
        quantizer: None,
        dc: 0,
        row: [0; 7],
        column: [0; 7],
    };

    pub(super) const fn is_intra(&self) -> bool {
        self.quantizer.is_some()
    }

    /// The level as if it had been coded with another step.
    const fn rescale(level: i32, from: i32, to: i32) -> i32 {
        if from == to || to <= 0 {
            return level;
        }
        const SHIFT: u32 = 18;
        let reciprocal = ((1 << SHIFT) + to / 2) / to;
        ((level as i64 * from as i64 * reciprocal as i64 + (1 << (SHIFT - 1))) >> SHIFT) as i32
    }

    fn dc_for(&self, quantizer: Quantizer) -> Option<i32> {
        self.quantizer
            .map(|own| Self::rescale(self.dc, own.dc_step(), quantizer.dc_step()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Left,
    Top,
}

/// The blocks around an intra block.
pub(super) struct Neighbors<'e> {
    pub(super) left: &'e Edges,
    pub(super) top_left: &'e Edges,
    pub(super) top: &'e Edges,
}

impl Neighbors<'_> {
    fn predict_dc(&self, quantizer: Quantizer, missing: Option<i32>) -> (i32, Direction) {
        let left = self.left.dc_for(quantizer).or(missing);
        let top = self.top.dc_for(quantizer).or(missing);
        match (left, top) {
            (None, None) => (0, Direction::Left),
            (Some(left), None) => (left, Direction::Left),
            (None, Some(top)) => (top, Direction::Top),
            (Some(left), Some(top)) => {
                let corner = self.top_left.dc_for(quantizer).or(missing).unwrap_or(0);
                if (corner - top).abs() <= (corner - left).abs() {
                    (left, Direction::Left)
                } else {
                    (top, Direction::Top)
                }
            }
        }
    }
}

/// Settings of an intra block.
pub(super) struct IntraBlock<'t> {
    pub(super) is_chroma: bool,
    pub(super) is_coded: bool,
    pub(super) predicts_ac: bool,
    pub(super) dc_table: usize,
    pub(super) quantizer: Quantizer,
    /// Predicted value of the edges of simple pictures.
    pub(super) uses_default_dc: bool,
    /// The scan follows the direction of the prediction.
    pub(super) has_directed_scan: bool,
    pub(super) coding: Coding<'t>,
}

fn read_dc_difference(bits: &mut BitReader<'_>, tables: &Tables, block: &IntraBlock<'_>) -> Parsed<i32> {
    const ESCAPE: u8 = 119;
    let codes = if block.is_chroma {
        &tables.dc_chroma
    } else {
        &tables.dc_luma
    };
    let Some(code) = codes[block.dc_table].read(bits) else {
        return malformed("VC-1 DC coefficient");
    };
    if code == 0 {
        return Ok(0);
    }
    let size = block.quantizer.size;
    // small quantizers need more precision
    let extra = match size {
        1 => 2,
        2 => 1,
        _ => 0,
    };
    let value = if code == ESCAPE {
        bits.read(8 + extra) as i32
    } else {
        let low = if extra > 0 { bits.read(extra) as i32 } else { 0 };
        (i32::from(code) << extra) + low - ((1 << extra) - 1)
    };
    Ok(if bits.flag() { -value } else { value })
}

impl IntraBlock<'_> {
    /// Reads the block with its levels scaled and tells what the next blocks are predicted from.
    pub(super) fn read(
        &self,
        bits: &mut BitReader<'_>,
        tables: &Tables,
        sizes: &mut PlainSizes,
        neighbors: &Neighbors<'_>,
        block: &mut Block,
    ) -> Parsed<Edges> {
        const MIDDLE: i32 = 1024;
        let quantizer = self.quantizer;
        let step = quantizer.dc_step();
        let missing = self.uses_default_dc.then(|| (MIDDLE + step / 2) / step);
        let difference = read_dc_difference(bits, tables, self)?;
        let (predicted, direction) = neighbors.predict_dc(quantizer, missing);
        let dc = (difference + predicted).clamp(i32::from(i16::MIN), i32::from(i16::MAX));
        if self.is_coded {
            let scan = match direction {
                _ if !self.has_directed_scan => self.coding.scan,
                _ if !self.predicts_ac => &scan::INTRA_NORMAL,
                Direction::Top => &scan::INTRA_HORIZONTAL,
                Direction::Left => &scan::INTRA_VERTICAL,
            };
            read_levels(bits, Coding { scan, ..self.coding }, sizes, (0, 1), block)?;
        }
        if self.predicts_ac {
            let from = if direction == Direction::Top {
                neighbors.top
            } else {
                neighbors.left
            };
            if let Some(other) = from.quantizer {
                let (levels, step) = if direction == Direction::Top {
                    (&from.row, 1)
                } else {
                    (&from.column, 8)
                };
                for (&level, place) in levels.iter().zip((step..).step_by(step)) {
                    block[place] += Edges::rescale(i32::from(level), other.ac_step(), quantizer.ac_step());
                }
            }
        }
        let keep = |place: usize| block[place].clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        let edges = Edges {
            quantizer: Some(quantizer),
            dc,
            row: std::array::from_fn(|at| keep(at + 1)),
            column: std::array::from_fn(|at| keep((at + 1) * 8)),
        };
        for level in &mut block[1..] {
            *level = quantizer.scale(*level);
        }
        block[0] = dc * step;
        Ok(edges)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn quantizer(size: i32) -> Quantizer {
        Quantizer {
            size,
            has_half_step: false,
            is_uniform: true,
        }
    }

    #[test]
    fn other_quantizers_are_rescaled() {
        let edges = Edges {
            quantizer: Some(quantizer(20)),
            dc: 10,
            ..Edges::NONE
        };
        assert_eq!(edges.dc_for(quantizer(20)), Some(10));
        assert_eq!(edges.dc_for(quantizer(4)), Some(20));
        assert_eq!(Edges::NONE.dc_for(quantizer(4)), None);
    }

    #[test]
    fn levels_away_from_zero_without_uniform_steps() {
        let quantizer = Quantizer {
            size: 10,
            has_half_step: false,
            is_uniform: false,
        };
        assert_eq!([-1, 0, 2].map(|level| quantizer.scale(level)), [-30, 0, 50]);
    }
}
