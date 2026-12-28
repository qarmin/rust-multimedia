//! Coefficients of blocks and the prediction of intra blocks from their neighbours.

use std::ops::Range;

use super::{
    super::{
        block::{dc_scaler, scale_uniform},
        header::signed,
        tables::{ALTERNATE_HORIZONTAL, CHROMA_DC_SIZES, LUMA_DC_SIZES},
    },
    Version,
    header::{Coding, Header},
    split::Part,
};
use crate::decoders::common::{
    blocks::{
        Block,
        bits::{BitReader, CodeTable},
        scan::{ALTERNATE_VERTICAL, ZIGZAG},
    },
    windows_media::{CoefficientTable, coefficients, progressive, scan, table},
};

type Fault = &'static str;

/// Codes from here on stand for a difference that follows with eight bits.
const DC_ESCAPE: u8 = 119;
const DC_BITS: u32 = 8;
/// Levels of version 1 and 2 are always this large.
const OLD_DC_SCALER: i32 = 8;
/// DC coefficient that stands for a neighbour that is not there.
const MIDDLE_DC: i32 = 1024;

/// Levels of a block that others are predicted from.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Edge {
    pub(super) dc: i32,
    row: [i32; 7],
    column: [i32; 7],
}

/// Blocks around the current one that are intra as well.
#[derive(Clone, Copy, Default)]
pub(super) struct Neighbours<'e> {
    pub(super) left: Option<&'e Edge>,
    pub(super) above_left: Option<&'e Edge>,
    pub(super) above: Option<&'e Edge>,
}

impl<'e> Neighbours<'e> {
    /// All predictions from the same block.
    pub(super) fn only(block: Option<&'e Edge>) -> Self {
        Self {
            left: block,
            above_left: block,
            above: block,
        }
    }
}

/// The data of a picture and what the codes of its blocks depend on.
pub(super) struct Stream<'d> {
    pub(super) bits: BitReader<'d>,
    pub(super) version: Version,
    pub(super) header: Header,
    /// Bits of the levels and runs that `WMV1` sends without a code, told by the first one of a picture.
    plain_sizes: Option<(u32, u32)>,
}

impl<'d> Stream<'d> {
    pub(super) const fn new(bits: BitReader<'d>, version: Version, header: Header) -> Self {
        Self {
            bits,
            version,
            header,
            plain_sizes: None,
        }
    }
}

/// Where the DC coefficient of a block is predicted from in the pictures of `WMV1` that use samples for it.
#[derive(Clone, Copy)]
pub(super) struct Directed {
    pub(super) from_above: bool,
    /// Sum of the samples of the block there, unless its own coefficient counts.
    pub(super) sum: Option<i32>,
}

/// How an intra block is coded.
#[derive(Clone, Copy)]
pub(super) struct IntraMode {
    pub(super) directed: Option<Directed>,
    pub(super) is_luma: bool,
    pub(super) is_coded: bool,
    pub(super) predicts_ac: bool,
}

pub(super) struct BlockReader {
    /// For luma of intra macroblocks and for everything else.
    coefficients: [[CoefficientTable; 3]; 2],
    /// By the set and whether they are for chroma.
    dc: [[CodeTable<u8>; 2]; 2],
    /// Sizes of the differences in the versions before 3.
    dc_sizes: [CodeTable<u8>; 2],
}

/// The codes of MPEG-4 with all bits inverted.
fn inverted(codes: &[(u16, u8, u8)]) -> CodeTable<u8> {
    let codes = codes.iter().take(DC_BITS as usize + 1);
    CodeTable::new(codes.map(|&(code, length, size)| (u32::from(code) ^ ((1 << length) - 1), length, size)))
}

impl BlockReader {
    pub(super) fn new() -> Self {
        Self {
            coefficients: [
                [
                    &coefficients::LOW_MOTION_INTRA,
                    &coefficients::HIGH_MOTION_INTRA,
                    &coefficients::MID_RATE_INTRA,
                ],
                [
                    &coefficients::LOW_MOTION_INTER,
                    &coefficients::HIGH_MOTION_INTER,
                    &coefficients::MID_RATE_INTER,
                ],
            ]
            .map(|sets| sets.map(CoefficientTable::new)),
            dc: [0, 1].map(|set| [table(&progressive::DC_LUMA[set]), table(&progressive::DC_CHROMA[set])]),
            dc_sizes: [inverted(&LUMA_DC_SIZES), inverted(&CHROMA_DC_SIZES)],
        }
    }

    fn table(&self, coding: Coding, is_intra_luma: bool) -> &CoefficientTable {
        &self.coefficients[usize::from(!is_intra_luma)][coding as usize]
    }

    fn intra_table(&self, header: &Header, is_luma: bool) -> &CoefficientTable {
        self.table(if is_luma { header.luma } else { header.chroma }, is_luma)
    }

    fn read_dc(&self, stream: &mut Stream<'_>, is_luma: bool) -> Result<i32, Fault> {
        const FAULT: Fault = "DC coefficient";
        let (bits, set) = (&mut stream.bits, stream.header.dc_codes);
        if stream.version < Version::Three {
            let size = self.dc_sizes[usize::from(!is_luma)].read(bits).ok_or(FAULT)?;
            return Ok(signed(bits, u32::from(size)));
        }
        let value = match self.dc[set][usize::from(!is_luma)].read(bits).ok_or(FAULT)? {
            0 => return Ok(0),
            DC_ESCAPE => bits.read(DC_BITS) as i32,
            value => i32::from(value),
        };
        Ok(if bits.flag() { -value } else { value })
    }

    /// Reads and predicts an intra block and leaves it ready for the transform.
    pub(super) fn read_intra(
        &self,
        stream: &mut Stream<'_>,
        mode: IntraMode,
        neighbours: Neighbours<'_>,
        block: &mut Block,
    ) -> Result<Edge, Fault> {
        let (version, header) = (stream.version, stream.header);
        let scaler = match version {
            Version::One | Version::Two => OLD_DC_SCALER,
            Version::Three => dc_scaler(header.quantizer, mode.is_luma),
            Version::Wmv1 | Version::Wmv2 => late_dc_scaler(header.quantizer, mode.is_luma),
        };
        let unknown = (MIDDLE_DC + scaler / 2) / scaler;
        let dc_of = |edge: Option<&Edge>| edge.map_or(unknown, |edge| edge.dc);
        let (left, corner, above) = (
            dc_of(neighbours.left),
            dc_of(neighbours.above_left),
            dc_of(neighbours.above),
        );
        let (across, down) = ((left - corner).abs(), (corner - above).abs());
        let from_above = mode.directed.map_or_else(
            || across < down || (across == down && version < Version::Wmv1),
            |directed| directed.from_above,
        );
        let scans = if version < Version::Wmv1 { &SCANS } else { &LATE_SCANS };
        let scan = match (mode.predicts_ac, from_above) {
            (false, _) => scans.normal,
            (true, true) => scans.horizontal,
            (true, false) => scans.vertical,
        };
        let sum = mode.directed.and_then(|directed| directed.sum);
        let predicted = match (sum, from_above) {
            (Some(sum), _) => (sum + 4 * scaler) / (8 * scaler),
            (None, true) => above,
            (None, false) => left,
        };
        let dc = predicted + self.read_dc(stream, mode.is_luma)?;
        block.fill(0);
        if mode.is_coded {
            let put = |index: usize, level| block[usize::from(scan[index])] = level;
            read_levels(stream, self.intra_table(&header, mode.is_luma), 1..BLOCK_SIZE, put)?;
        }
        if mode.predicts_ac {
            let source = if from_above { neighbours.above } else { neighbours.left };
            if let Some(edge) = source {
                let (values, step) = if from_above { (&edge.row, 1) } else { (&edge.column, 8) };
                for (index, &value) in (1..).zip(values) {
                    block[index * step] += value;
                }
            }
        }
        let edge = Edge {
            dc,
            row: std::array::from_fn(|index| block[index + 1]),
            column: std::array::from_fn(|index| block[(index + 1) * 8]),
        };
        scale_uniform(block, header.quantizer);
        block[0] = (dc * scaler).clamp(-LARGEST_DC, LARGEST_DC);
        Ok(edge)
    }

    /// Reads the differences to a prediction, ready for the transform.
    pub(super) fn read_inter(&self, stream: &mut Stream<'_>, part: Part, block: &mut Block) -> Result<(), Fault> {
        block.fill(0);
        let scan = part.scan(stream.version);
        let put = |index: usize, level| block[usize::from(scan[index])] = level;
        read_levels(stream, self.table(stream.header.chroma, false), 0..scan.len(), put)?;
        scale_uniform(block, stream.header.quantizer);
        Ok(())
    }

    /// Reads an intra block only to see whether it is valid.
    pub(super) fn skip_intra(&self, stream: &mut Stream<'_>, is_luma: bool, is_coded: bool) -> Result<(), Fault> {
        self.read_dc(stream, is_luma)?;
        if is_coded {
            let table = self.intra_table(&stream.header, is_luma);
            read_levels(stream, table, 1..BLOCK_SIZE, |_, _| {})?;
        }
        Ok(())
    }

    /// Reads differences to a prediction only to see whether they are valid.
    pub(super) fn skip_inter(&self, stream: &mut Stream<'_>, part: Part) -> Result<(), Fault> {
        let places = 0..part.scan(stream.version).len();
        read_levels(stream, self.table(stream.header.chroma, false), places, |_, _| {})
    }
}

/// Orders of the coefficients.
pub(super) struct Scans {
    pub(super) inter: &'static [u8; 64],
    normal: &'static [u8; 64],
    /// For blocks predicted from above and from the left.
    horizontal: &'static [u8; 64],
    vertical: &'static [u8; 64],
}

pub(super) const SCANS: Scans = Scans {
    inter: &ZIGZAG,
    normal: &ZIGZAG,
    horizontal: &ALTERNATE_HORIZONTAL,
    vertical: &ALTERNATE_VERTICAL,
};
/// Those that VC-1 took over.
pub(super) const LATE_SCANS: Scans = Scans {
    inter: &scan::INTER_8X8,
    normal: &scan::INTRA_NORMAL,
    horizontal: &scan::INTRA_HORIZONTAL,
    vertical: &scan::INTRA_VERTICAL,
};

const fn late_dc_scaler(quantizer: i32, is_luma: bool) -> i32 {
    match (quantizer, is_luma) {
        (..5, _) => 8,
        (_, true) => quantizer / 2 + 6,
        (_, false) => i32::midpoint(quantizer, 13),
    }
}

fn plain_sizes(bits: &mut BitReader<'_>, quantizer: i32) -> (u32, u32) {
    /// Below it levels may be large.
    const COARSE: i32 = 8;
    const LONGEST: u32 = 6;
    let level = if quantizer < COARSE {
        match bits.read(3) {
            0 => 8 + bits.read(1),
            size => size,
        }
    } else {
        2 + (0..LONGEST).find(|_| bits.flag()).unwrap_or(LONGEST)
    };
    (level, 3 + bits.read(2))
}

const BLOCK_SIZE: usize = 64;
/// Neighbours of damaged pictures could sum up to anything.
const LARGEST_DC: i32 = 1 << 14;

/// Hands the levels to `put`, with their indices, which have to be among `places`.
fn read_levels(
    stream: &mut Stream<'_>,
    table: &CoefficientTable,
    places: Range<usize>,
    mut put: impl FnMut(usize, i32),
) -> Result<(), Fault> {
    // the first coefficient of intra blocks is coded on its own
    let is_intra = places.start > 0;
    let mut index = places.start;
    loop {
        let (run, level, is_last) = read_level(stream, table, is_intra)?;
        index += run;
        if index >= places.end {
            return Err("number of coefficients");
        }
        put(index, level);
        index += 1;
        if is_last {
            return Ok(());
        }
    }
}

/// Zeros in front of the next coefficient, its level and whether it is the last.
fn read_level(stream: &mut Stream<'_>, table: &CoefficientTable, is_intra: bool) -> Result<(usize, i32, bool), Fault> {
    const FAULT: Fault = "code of a coefficient";
    let version = stream.version;
    let bits = &mut stream.bits;
    let escape = table.set.runs.len();
    let mut index = usize::from(table.codes.read(bits).ok_or(FAULT)?);
    let (mut more_run, mut more_level) = (false, false);
    if index == escape {
        if version > Version::One {
            more_level = bits.flag();
            more_run = !more_level && bits.flag();
        }
        if !more_level && !more_run {
            let is_last = bits.flag();
            if version >= Version::Wmv1 {
                let quantizer = stream.header.quantizer;
                let (level_bits, run_bits) = *stream.plain_sizes.get_or_insert_with(|| plain_sizes(bits, quantizer));
                let run = bits.read(run_bits) as usize;
                let is_negative = bits.flag();
                let level = bits.read(level_bits) as i32;
                return Ok((run, if is_negative { -level } else { level }, is_last));
            }
            let run = bits.read(6) as usize;
            let level = i32::from(bits.read(8) as u8 as i8);
            return Ok((run, level, is_last));
        }
        index = usize::from(table.codes.read(bits).ok_or(FAULT)?);
        if index == escape {
            return Err(FAULT);
        }
    }
    let is_last = index >= table.set.first_last;
    let (mut run, mut level) = (usize::from(table.set.runs[index]), i32::from(table.set.levels[index]));
    if more_level {
        level += i32::from(table.largest_levels[usize::from(is_last)][run]);
    } else if more_run {
        run += usize::from(table.largest_runs[usize::from(is_last)][level as usize])
            + usize::from(version >= Version::Wmv1 || (!is_intra && version == Version::Three));
    }
    Ok((run, if bits.flag() { -level } else { level }, is_last))
}
