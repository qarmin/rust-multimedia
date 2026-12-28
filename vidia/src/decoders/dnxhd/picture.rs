//! Macroblocks and their samples, SMPTE ST 2019-1, sections 6.3 and 8.

use std::iter;

use super::{
    codes::{Block, COEFFICIENTS, Dequantizer, read_block},
    header::{Header, MACROBLOCK, Rows},
};
use crate::decoders::common::{
    bit_reader::BitReader,
    error::{Error, Result},
    float_transform::{self, Range},
    interrupt,
    media::Chroma,
    parallel, with_avx2,
};

const BLOCK: usize = 8;
const ROW: &str = "DNxHD macroblocks";
/// Bits of the largest numbers that the transform gives; 12 bit samples are coded with the precision of 10 bits.
const MAX_RANGE_BITS: u32 = 13;
const RANGE_BITS: u32 = 3;
/// Encoders round and use the numbers a bit beyond the range.
const MARGIN: i32 = 4;

/// Plane and place in it, in blocks from the corner of the macroblock.
type Layout = [(u8, u8, u8)];

const LAYOUT_420: &Layout = &[(0, 0, 0), (0, 1, 0), (1, 0, 0), (2, 0, 0), (0, 0, 1), (0, 1, 1)];
const LAYOUT_422: &Layout = &[
    (0, 0, 0),
    (0, 1, 0),
    (1, 0, 0),
    (2, 0, 0),
    (0, 0, 1),
    (0, 1, 1),
    (1, 0, 1),
    (2, 0, 1),
];
const LAYOUT_444: &Layout = &[
    (0, 0, 0),
    (0, 1, 0),
    (1, 0, 0),
    (1, 1, 0),
    (2, 0, 0),
    (2, 1, 0),
    (0, 0, 1),
    (0, 1, 1),
    (1, 0, 1),
    (1, 1, 1),
    (2, 0, 1),
    (2, 1, 1),
];
/// Channels of RGB pictures in the order of the planes of a frame: green, blue, red.
const RGB_PLANES: [usize; 3] = [2, 0, 1];

/// Samples of a frame.
pub(super) struct Planes {
    pub(super) samples: [Vec<u16>; 3],
    /// `None` as well when it is coded in a way that is not known.
    pub(super) alpha: Option<Vec<u16>>,
    widths: [usize; 3],
    pub(super) size: (u32, u32),
    pub(super) chroma: Chroma,
    pub(super) bits: u32,
    /// Whether the macroblocks of an RGB picture hold YCbCr, known from the first one on.
    is_converted: Option<bool>,
}

impl Planes {
    pub(super) fn new(header: &Header<'_>, has_samples: bool) -> Self {
        let chroma = header.chroma.plane_size(header.size.0, header.size.1);
        let sizes = [header.size, chroma, chroma];
        let has_alpha = has_samples && header.has_alpha && !header.is_alpha_lossless;
        Self {
            // lost macroblocks hide what is below them
            alpha: has_alpha.then(|| vec![(1 << header.bits) - 1; header.size.0 as usize * header.size.1 as usize]),
            // lost macroblocks stay gray
            samples: sizes.map(|(width, height)| {
                let count = if has_samples {
                    width as usize * height as usize
                } else {
                    0
                };
                vec![1 << (header.bits - 1); count]
            }),
            widths: sizes.map(|(width, _)| width as usize),
            size: header.size,
            chroma: header.chroma,
            bits: header.bits,
            is_converted: None,
        }
    }

    pub(super) const fn is_rgb_as_ycbcr(&self) -> bool {
        matches!(self.is_converted, Some(true))
    }

    pub(super) fn fits(&self, header: &Header<'_>) -> bool {
        self.size == header.size && self.chroma == header.chroma && self.bits == header.bits
    }

    /// Cuts the planes into the parts that the rows of macroblocks cover.
    fn bands(&mut self, header: &Header<'_>) -> impl Iterator<Item = Band<'_>> {
        let rows = MACROBLOCK * if header.is_field() { 2 } else { 1 };
        let chroma_rows = if self.chroma == Chroma::Yuv420 { rows / 2 } else { rows };
        let widths = self.widths;
        let alpha = self.alpha.as_deref_mut().unwrap_or_default();
        let alpha = alpha
            .chunks_mut(widths[0] * rows)
            .chain(iter::repeat_with(Default::default));
        let [luma, blue, red] = &mut self.samples;
        let luma = luma.chunks_mut(widths[0] * rows);
        let [blue, red] = [blue, red].map(|plane| plane.chunks_mut(widths[1] * chroma_rows));
        let planes = luma.zip(blue).zip(red).zip(alpha);
        planes.map(move |(((luma, blue), red), alpha)| Band {
            planes: [luma, blue, red],
            alpha,
            widths,
        })
    }
}

/// The rows of a frame that a row of macroblocks covers.
#[derive(Default)]
struct Band<'a> {
    planes: [&'a mut [u16]; 3],
    /// Empty when nobody wants it.
    alpha: &'a mut [u16],
    widths: [usize; 3],
}

type Samples = [[u16; BLOCK]; BLOCK];

/// Writes the part of a block that lies in the picture; `step` is the distance of its rows.
#[inline(always)]
fn write(plane: &mut [u16], width: usize, (x, y): (usize, usize), step: usize, samples: &Samples) {
    let rows = plane.chunks_exact_mut(width.max(1)).skip(y).step_by(step);
    for (row, samples) in rows.zip(samples) {
        if let Some(row) = row.get_mut(x..x + BLOCK) {
            row.copy_from_slice(samples);
        } else if let Some(row) = row.get_mut(x..) {
            row.copy_from_slice(&samples[..row.len()]);
        }
    }
}

/// The samples of a block with more than its first coefficient, or with that alone.
#[inline(always)]
fn samples_of(block: Block, is_detailed: bool, range: Range) -> Samples {
    if !is_detailed {
        return [[float_transform::flat_sample(block[0] as f32, range); BLOCK]; BLOCK];
    }
    let mut numbers = [[0.0; BLOCK]; BLOCK];
    for (number, value) in numbers.as_flattened_mut().iter_mut().zip(block) {
        *number = value as f32;
    }
    float_transform::samples(&numbers, range)
}

/// First row in the band of a block that is `down` blocks below the top, and the distance of its rows. `is_field` when the macroblock keeps its
/// fields apart.
#[inline(always)]
const fn rows_of(rows: Rows, is_field: bool, down: usize) -> (usize, usize) {
    match rows {
        Rows::TopField => (2 * down * BLOCK, 2),
        Rows::BottomField => (2 * down * BLOCK + 1, 2),
        _ if is_field => (down, 2),
        _ => (down * BLOCK, 1),
    }
}

/// Whether the first macroblock of an RGB picture says that it holds YCbCr.
fn is_converted(header: &Header<'_>) -> Option<bool> {
    let (_, data) = (0..header.macroblock_rows).find_map(|row| header.row(row))?;
    let mut bits = BitReader::new(data);
    Some(MacroblockHeader::read(&mut bits, header.rows).is_converted)
}

/// Decodes a coding unit. Other rows are decoded all the same when one is damaged, the error tells the first.
pub(super) fn decode(header: &Header<'_>, planes: &mut Planes, offset: u64, threads: usize) -> Result<()> {
    if header.is_rgb && planes.is_converted.is_none() {
        planes.is_converted = is_converted(header);
    }
    let is_rgb_as_ycbcr = planes.is_rgb_as_ycbcr();
    let rows = {
        let mut bands = planes.bands(header);
        (0..header.macroblock_rows)
            .map(|row| (row, bands.next().unwrap_or_default()))
            .collect()
    };
    let results = parallel::map(threads, rows, |(row, mut band)| {
        if interrupt::requested() {
            return Ok(true);
        }
        let (start, data) = header.row(row).ok_or(Error::Malformed {
            what: "places of rows in DNxHD frame",
            offset,
        })?;
        decode_row(header, data, is_rgb_as_ycbcr, &mut band).map_err(|error| match error {
            Fault::Damaged(what) => Error::Malformed {
                what,
                offset: offset + (header.unit.len() - header.payload.len() + start) as u64,
            },
            Fault::Unsupported => Error::Unsupported("mixture of RGB and YCbCr in DNxHD".to_owned()),
        })
    });
    let mut result = Ok(());
    for row in results {
        match row {
            Ok(true) => {}
            Ok(false) => planes.alpha = None,
            Err(error) => result = result.and(Err(error)),
        }
    }
    result
}

struct MacroblockHeader {
    is_field: bool,
    factor: u32,
    is_converted: bool,
}

impl MacroblockHeader {
    #[inline(always)]
    fn read(bits: &mut BitReader<'_>, rows: Rows) -> Self {
        Self {
            is_field: rows == Rows::Adaptive && bits.flag(),
            factor: bits.read(if rows == Rows::Adaptive { 10 } else { 11 }),
            is_converted: bits.flag(),
        }
    }
}

enum Fault {
    Damaged(&'static str),
    Unsupported,
}

impl From<&'static str> for Fault {
    fn from(what: &'static str) -> Self {
        Self::Damaged(what)
    }
}

/// Returns whether the transparency was understood, if there is any.
fn decode_row(header: &Header<'_>, data: &[u8], is_rgb_as_ycbcr: bool, band: &mut Band<'_>) -> Result<bool, Fault> {
    with_avx2!(
        decode_row_with(
            header: &Header<'_>,
            data: &[u8],
            is_rgb_as_ycbcr: bool,
            band: &mut Band<'_>,
        ) -> Result<bool, Fault>
    )
}

#[inline(always)]
fn decode_row_with(
    header: &Header<'_>,
    data: &[u8],
    is_rgb_as_ycbcr: bool,
    band: &mut Band<'_>,
) -> Result<bool, Fault> {
    let profile = &header.profile;
    let (layout, blocks_across): (_, [usize; 3]) = match header.chroma {
        Chroma::Yuv420 => (LAYOUT_420, [2, 1, 1]),
        Chroma::Yuv444 => (LAYOUT_444, [2, 2, 2]),
        _ => (LAYOUT_422, [2, 1, 1]),
    };
    let blocks_down = |plane: usize| {
        if plane > 0 && header.chroma == Chroma::Yuv420 {
            1
        } else {
            2
        }
    };
    let index_bits = index_bits(header);
    let range = 1 << (header.bits + RANGE_BITS - 1).min(MAX_RANGE_BITS - 1);
    let largest = range + range / MARGIN;
    let scale = if header.bits + RANGE_BITS > MAX_RANGE_BITS {
        4.0
    } else {
        1.0
    };
    let samples_range = Range::new(header.bits, scale);
    let mut bits = BitReader::new(data);
    let mut predictions = [0; 3];
    let mut dequantizers = None;
    for column in 0..(header.size.0 as usize).div_ceil(MACROBLOCK) {
        let MacroblockHeader {
            is_field,
            factor,
            is_converted,
        } = MacroblockHeader::read(&mut bits, header.rows);
        if header.is_rgb && is_rgb_as_ycbcr != is_converted {
            return Err(Fault::Unsupported);
        }
        if dequantizers.as_ref().is_none_or(|&(known, _)| known != factor) {
            let weights = [profile.luma_weights, profile.chroma_weights];
            let new = weights.map(|weights| Dequantizer::new(weights, factor, profile.shift, largest));
            dequantizers = Some((factor, new));
        }
        let Some((_, dequantizers)) = &dequantizers else {
            return Err(ROW.into());
        };
        for &(channel, across, down) in layout {
            let (channel, across, down) = (usize::from(channel), usize::from(across), usize::from(down));
            let dequantizer = &dequantizers[channel.min(1)];
            let mut block: Block = [0; COEFFICIENTS];
            let is_detailed = read_block(
                profile.codes,
                &mut bits,
                index_bits,
                dequantizer,
                &mut predictions[channel],
                &mut block,
            )?;
            if band.planes[channel].is_empty() {
                continue;
            }
            let samples = samples_of(block, is_detailed, samples_range);
            let (y, step) = rows_of(header.rows, is_field && blocks_down(channel) == 2, down);
            let x = (column * blocks_across[channel] + across) * BLOCK;
            let plane = if header.is_rgb && !is_converted {
                RGB_PLANES[channel]
            } else {
                channel
            };
            write(band.planes[plane], band.widths[plane], (x, y), step, &samples);
        }
        if bits.is_overread() {
            return Err(ROW.into());
        }
    }
    if header.has_alpha {
        return Ok(band.alpha.is_empty() || decode_alpha(header, bits, largest, samples_range, band));
    }
    // what follows is padding to four bytes, or as much as the encoder needs to fill the frame
    if !bits.is_rest_zero() {
        return Err("DNxHD macroblocks, data left over".into());
    }
    Ok(true)
}

/// Bits of what follows the code of a large amplitude.
#[inline(always)]
const fn index_bits(header: &Header<'_>) -> u32 {
    if header.bits > 8 { 6 } else { 4 }
}

/// The transparency of a row, which follows its macroblocks and is coded as luma is (section 8.1.2). Returns whether it made sense up to the
/// end of the row. It is no damage when it did not, as no file was available to compare this with.
#[inline(always)]
fn decode_alpha(header: &Header<'_>, mut bits: BitReader<'_>, largest: i32, range: Range, band: &mut Band<'_>) -> bool {
    let profile = &header.profile;
    let mut prediction = 0;
    for column in 0..(header.size.0 as usize).div_ceil(MACROBLOCK) {
        let MacroblockHeader { is_field, factor, .. } = MacroblockHeader::read(&mut bits, header.rows);
        let dequantizer = Dequantizer::new(profile.luma_weights, factor, profile.shift, largest);
        for (across, down) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            let mut block: Block = [0; COEFFICIENTS];
            let is_detailed = read_block(
                profile.codes,
                &mut bits,
                index_bits(header),
                &dequantizer,
                &mut prediction,
                &mut block,
            );
            let Ok(is_detailed) = is_detailed else {
                return false;
            };
            let samples = samples_of(block, is_detailed, range);
            let (y, step) = rows_of(header.rows, is_field, down);
            let x = (2 * column + across) * BLOCK;
            write(band.alpha, band.widths[0], (x, y), step, &samples);
        }
        if bits.is_overread() {
            return false;
        }
    }
    bits.is_rest_zero()
}
