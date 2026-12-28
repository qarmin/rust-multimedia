//! One slice, SMPTE RDD 36, sections 5.3 and 7.

use super::{
    codes::{Block, COEFFICIENTS, MAX_BLOCKS, read_alpha, read_coefficients},
    header::{Alpha, FrameHeader, Weights},
    picture::{INTERLACED, MACROBLOCK, PROGRESSIVE},
};
use crate::decoders::common::{
    float_transform::{self, Range},
    media::Chroma,
    with_avx2,
};

const BLOCK: usize = 8;
const MAX_QUANTIZER: u8 = 224;
/// Quantizers above it grow in larger steps.
const LAST_FINE_QUANTIZER: i32 = 128;
const HEADER: &str = "ProRes slice header";

/// The rows of a frame that a row of macroblocks covers.
pub(super) struct Band<'a> {
    pub(super) planes: [&'a mut [u16]; 3],
    /// Transparency, empty when there is none or nobody wants samples.
    pub(super) alpha: &'a mut [u16],
    pub(super) widths: [usize; 3],
    pub(super) bits: u32,
}

impl Band<'_> {
    /// Writes the part of a block that lies in the picture; `step` is the distance of its rows.
    #[inline(always)]
    fn write(&mut self, plane: usize, (x, y): (usize, usize), step: usize, samples: &[[u16; BLOCK]; BLOCK]) {
        let width = self.widths[plane];
        let rows = self.planes[plane].chunks_exact_mut(width).skip(y).step_by(step);
        for (row, samples) in rows.zip(samples) {
            if let Some(row) = row.get_mut(x..x + BLOCK) {
                row.copy_from_slice(samples);
            } else if let Some(row) = row.get_mut(x..) {
                row.copy_from_slice(&samples[..row.len()]);
            }
        }
    }

    /// Writes the transparency of a slice that lies in the picture, section 7.5.2.
    fn write_alpha(&mut self, place: &Place, is_deep: bool, values: &[u16]) {
        let most = (1_u32 << self.bits) - 1;
        let covered = if is_deep {
            u32::from(u16::MAX)
        } else {
            u32::from(u8::MAX)
        };
        let rows = self.alpha.chunks_exact_mut(self.widths[0]);
        let rows = rows.skip(place.first_row).step_by(place.step).take(place.visible_rows);
        for (row, values) in rows.zip(values.chunks_exact(place.size * MACROBLOCK)) {
            let row = row.iter_mut().skip(place.column * MACROBLOCK);
            for (sample, &value) in row.zip(values) {
                *sample = ((u32::from(value) * most + covered / 2) / covered) as u16;
            }
        }
    }
}

/// Transparency of eight macroblocks.
const MAX_ALPHA: usize = MAX_BLOCKS / 4 * MACROBLOCK * MACROBLOCK;

/// How coefficients become numbers for the transform.
struct Dequantizer {
    factors: [f32; COEFFICIENTS],
    /// The transform of valid samples gives numbers of 12 bits, which the encoder rounds to a multiple of the factor.
    limits: [f32; COEFFICIENTS],
}

impl Dequantizer {
    #[inline(always)]
    fn new(weights: &Weights, quantizer: i32) -> Self {
        const LARGEST: f32 = 2048.0 * 1.25;
        let mut result = Self {
            factors: [0.0; COEFFICIENTS],
            limits: [0.0; COEFFICIENTS],
        };
        for ((factor, limit), &weight) in result.factors.iter_mut().zip(&mut result.limits).zip(weights) {
            *factor = (i32::from(weight) * quantizer) as f32 / 8.0;
            *limit = LARGEST + *factor;
        }
        result
    }

    /// The numbers and whether valid samples can give them.
    #[inline(always)]
    fn apply(&self, block: &Block) -> ([[f32; BLOCK]; BLOCK], bool) {
        let mut numbers = [[0.0; BLOCK]; BLOCK];
        let mut excess = 0;
        for index in 0..COEFFICIENTS {
            let number = block[index] as f32 * self.factors[index];
            excess |= u32::from(number.abs() > self.limits[index]);
            numbers.as_flattened_mut()[index] = number;
        }
        (numbers, excess == 0)
    }
}

/// Where a slice lies in its band.
pub(super) struct Place {
    /// In macroblocks.
    pub(super) column: usize,
    /// Macroblocks of the slice.
    pub(super) size: usize,
    /// First row of the field and the distance of its rows.
    pub(super) first_row: usize,
    pub(super) step: usize,
    /// Rows of the frame or field that lie in this row of macroblocks.
    pub(super) visible_rows: usize,
}

struct SliceData<'a> {
    quantizer: i32,
    planes: [&'a [u8]; 3],
    alpha: &'a [u8],
}

impl<'a> SliceData<'a> {
    fn parse(data: &'a [u8], has_alpha: bool) -> Option<Self> {
        let size_at = |at: usize| Some(usize::from(u16::from_be_bytes(*data.get(at..)?.first_chunk()?)));
        let header_size = usize::from(data.first()? >> 3);
        let index = *data.get(1).filter(|index| (1..=MAX_QUANTIZER).contains(index))?;
        let index = i32::from(index);
        let content = data.get(header_size..)?;
        let (luma, rest) = content.split_at_checked(size_at(2)?)?;
        let (blue, rest) = rest.split_at_checked(size_at(4)?)?;
        let (red, alpha) = rest.split_at_checked(if has_alpha { size_at(6)? } else { rest.len() })?;
        Some(Self {
            quantizer: index + 3 * (index - LAST_FINE_QUANTIZER).max(0),
            planes: [luma, blue, red],
            alpha,
        })
    }
}

pub(super) fn decode_slice(
    header: &FrameHeader,
    data: &[u8],
    place: &Place,
    band: &mut Band<'_>,
) -> Result<(), &'static str> {
    with_avx2!(
        decode_slice_with(
            header: &FrameHeader,
            data: &[u8],
            place: &Place,
            band: &mut Band<'_>,
        ) -> Result<(), &'static str>
    )
}

#[inline(always)]
fn decode_slice_with(
    header: &FrameHeader,
    data: &[u8],
    place: &Place,
    band: &mut Band<'_>,
) -> Result<(), &'static str> {
    let slice = SliceData::parse(data, header.alpha != Alpha::None).ok_or(HEADER)?;
    let scan = if place.step == 1 { &PROGRESSIVE } else { &INTERLACED };
    let range = Range::new(band.bits, (1 << band.bits) as f32 / 512.0);
    let mut result = Ok(());
    for (plane, data) in slice.planes.into_iter().enumerate() {
        let is_narrow = plane > 0 && header.chroma == Chroma::Yuv422;
        let blocks_across = if is_narrow { 1 } else { 2 };
        let blocks_each = 2 * blocks_across;
        let weights = if plane == 0 {
            &header.luma_weights
        } else {
            &header.chroma_weights
        };
        let mut blocks = [[0; COEFFICIENTS]; MAX_BLOCKS];
        let count = place.size * blocks_each;
        result = result.and(read_coefficients(data, count, scan, &mut blocks));
        let dequantizer = Dequantizer::new(weights, slice.quantizer);
        let mut is_in_range = true;
        for (index, block) in blocks.iter().take(count).enumerate() {
            let part = index % blocks_each;
            // luma goes row by row, chroma column by column
            let (column, row) = if plane == 0 {
                (part % 2, part / 2)
            } else {
                (part / 2, part % 2)
            };
            let x = ((place.column + index / blocks_each) * blocks_across + column) * BLOCK;
            let y = row * BLOCK * place.step + place.first_row;
            let (numbers, is_valid) = dequantizer.apply(block);
            // the encoder of ffmpeg fills rows of a field below the picture with anything
            is_in_range &= is_valid || (row + 1) * BLOCK > place.visible_rows;
            if band.planes[plane].is_empty() {
                continue;
            }
            let samples = if block[1..].iter().fold(0, |any, value| any | value) == 0 {
                [[float_transform::flat_sample(numbers[0][0], range); BLOCK]; BLOCK]
            } else {
                float_transform::samples(&numbers, range)
            };
            band.write(plane, (x, y), place.step, &samples);
        }
        if !is_in_range {
            result = result.and(Err("ProRes coefficients out of range"));
        }
    }
    if header.alpha != Alpha::None {
        let is_deep = header.alpha == Alpha::Sixteen;
        let width = place.size * MACROBLOCK;
        let mut values = [0; MAX_ALPHA];
        // the encoder of ffmpeg writes the rows below the picture as well
        let values = &mut values[..width * MACROBLOCK];
        let read = read_alpha(slice.alpha, is_deep, width * place.visible_rows, values);
        if read.is_ok() {
            band.write_alpha(place, is_deep, values);
        }
        result = result.and(read);
    }
    result
}
