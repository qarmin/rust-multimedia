//! Slices: where they are, RFC 9043, sections 4.5 to 4.9, and their samples, sections 3.1 to 3.8.

use super::{
    coder::{INITIAL_STATE, NUMBER_STATES, NumberStates, RangeCoder},
    golomb::{GolombCoder, Statistics},
    parameters::{Coder, Parameters, TableSet, Version},
    picture::{Area, SliceSamples},
};
use crate::decoders::common::{checksum::remainder, interrupt, with_avx2};

const SIZE_BYTES: usize = 3;
const CHECKED_FOOTER: usize = SIZE_BYTES + 5;
/// The range coder may read this many bytes that are not there, as encoders leave out zeros at the end.
const MAX_OVERREAD: usize = 2;
/// Bytes that a slice may have behind its last symbol.
const MAX_REST: usize = 4;
/// Luma, chroma and transparency learn separately.
const PLANE_KINDS: usize = 3;
/// Samples to the left and right of a row that the prediction looks at.
const BORDER: usize = 2;
const SIGN_16: i32 = 1 << 15;
/// Transparency comes behind green, blue and red.
const EXTRA_OF_RGB: usize = 3;

const CUT: &str = "FFV1 slice, data ends early";
const REST: &str = "FFV1 slice, data left over";

/// Divides a picture with footers into its slices; the footer is a part of the slice.
pub(super) fn split(data: &[u8], has_checksums: bool) -> Option<Vec<&[u8]>> {
    let footer = if has_checksums { CHECKED_FOOTER } else { SIZE_BYTES };
    let mut slices = Vec::new();
    let mut rest = data;
    while !rest.is_empty() {
        let (_, tail) = rest.split_at_checked(rest.len().checked_sub(footer)?)?;
        let size = tail[..SIZE_BYTES]
            .iter()
            .fold(0, |size, &byte| size << 8 | usize::from(byte));
        let (front, slice) = rest.split_at_checked(rest.len().checked_sub(size + footer)?)?;
        slices.push(slice);
        rest = front;
    }
    slices.reverse();
    Some(slices)
}

/// Checks a slice with its footer and returns what is in front of it.
pub(super) fn content(slice: &[u8], has_checksums: bool) -> Result<&[u8], &'static str> {
    let footer = if has_checksums { CHECKED_FOOTER } else { SIZE_BYTES };
    if has_checksums && remainder(slice) != 0 {
        return Err("FFV1 slice, checksum");
    }
    Ok(&slice[..slice.len() - footer])
}

/// Place of a slice in the raster.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Place {
    pub(super) x: u32,
    pub(super) y: u32,
    pub(super) width: u32,
    pub(super) height: u32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Header {
    pub(super) place: Place,
    /// Index of the quantization tables for each kind of plane.
    table_sets: [usize; PLANE_KINDS],
}

impl Header {
    /// Of a picture that is one slice.
    pub(super) const WHOLE: Self = Self {
        place: Place {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        },
        table_sets: [0; PLANE_KINDS],
    };

    pub(super) fn parse(coder: &mut RangeCoder<'_>, parameters: &Parameters) -> Result<Self, &'static str> {
        const FAULT: &str = "FFV1 slice header";
        let states = &mut [INITIAL_STATE; NUMBER_STATES];
        let place = Place {
            x: coder.unsigned(states),
            y: coder.unsigned(states),
            width: coder.unsigned(states).saturating_add(1),
            height: coder.unsigned(states).saturating_add(1),
        };
        if place.x.saturating_add(place.width) > parameters.raster.0
            || place.y.saturating_add(place.height) > parameters.raster.1
        {
            return Err(FAULT);
        }
        let mut table_sets = [0; PLANE_KINDS];
        for index in &mut table_sets[..2 + usize::from(parameters.has_extra_plane)] {
            *index = coder.unsigned(states) as usize;
            if *index >= parameters.table_sets.len() {
                return Err(FAULT);
            }
        }
        // structure of the picture and aspect ratio of its samples
        for _ in 0..3 {
            coder.unsigned(states);
        }
        Ok(Self { place, table_sets })
    }
}

/// What the contexts of one kind of plane have learned.
#[derive(Clone, Debug)]
enum Contexts {
    Range(Vec<NumberStates>),
    Golomb(Vec<Statistics>),
}

impl Contexts {
    fn new(coder: Coder, tables: &TableSet) -> Self {
        match coder {
            Coder::Golomb => Self::Golomb(vec![Statistics::default(); tables.contexts]),
            Coder::Range => Self::Range(
                tables
                    .initial_states
                    .clone()
                    .unwrap_or_else(|| vec![[INITIAL_STATE; NUMBER_STATES]; tables.contexts]),
            ),
        }
    }
}

/// What a slice leaves for the one at the same place in the next picture.
#[derive(Clone, Debug)]
pub(super) struct Memory {
    pub(super) place: Place,
    kinds: Vec<Contexts>,
}

impl Memory {
    pub(super) fn new(header: &Header, parameters: &Parameters) -> Self {
        let count = 2 + usize::from(parameters.has_extra_plane);
        let sets = header.table_sets[..count].iter();
        Self {
            place: header.place,
            kinds: sets
                .map(|&index| Contexts::new(parameters.coder, &parameters.table_sets[index]))
                .collect(),
        }
    }
}

/// The last three rows of a plane with their borders, the current one first.
struct Rows([Vec<i32>; 3]);

impl Rows {
    fn new(width: usize) -> Self {
        Self(std::array::from_fn(|_| vec![0; width + BORDER + 1]))
    }

    /// Makes the current row the one above.
    fn advance(&mut self) {
        self.0.rotate_right(1);
        let [current, above, _] = &mut self.0;
        current[BORDER - 1] = above[BORDER];
        let last = above.len() - 1;
        if last > BORDER {
            above[last] = above[last - 1];
        }
    }

    fn samples(&self) -> &[i32] {
        &self.0[0][BORDER..self.0[0].len() - 1]
    }
}

/// Reads how much the samples of a row differ from their predictions. No closure, as the compiler does not make those a
/// part of a function that is compiled for AVX2.
trait Differences {
    fn next(&mut self, context: usize, samples_left: usize) -> i32;
}

struct RangeDifferences<'a, 'b> {
    coder: &'a mut RangeCoder<'b>,
    states: &'a mut [NumberStates],
}

impl Differences for RangeDifferences<'_, '_> {
    #[inline(always)]
    fn next(&mut self, context: usize, _: usize) -> i32 {
        self.coder.signed(&mut self.states[context])
    }
}

struct GolombDifferences<'a, 'b> {
    coder: &'a mut GolombCoder<'b>,
    states: &'a mut [Statistics],
}

impl Differences for GolombDifferences<'_, '_> {
    #[inline(always)]
    fn next(&mut self, context: usize, samples_left: usize) -> i32 {
        self.coder
            .difference(context == 0, samples_left, &mut self.states[context])
    }
}

struct RowDecoder<'a> {
    tables: &'a TableSet,
    /// Bits of a sample as it is coded.
    bits: u32,
    /// Prediction takes the samples for signed numbers, RFC 9043, section 3.3.1.
    is_signed: bool,
}

#[inline(always)]
const fn median(left: i32, top: i32, gradient: i32) -> i32 {
    let (low, high) = if left < top { (left, top) } else { (top, left) };
    if gradient < low {
        low
    } else if gradient > high {
        high
    } else {
        gradient
    }
}

impl RowDecoder<'_> {
    #[inline(always)]
    fn decode(&self, rows: &mut Rows, differences: &mut impl Differences) {
        let [current, above, above_that] = &mut rows.0;
        let width = current.len() - BORDER - 1;
        let mask = (1 << self.bits) - 1;
        let tables = &*self.tables.tables;
        let quantize = |table: usize, value: i32| tables[table][usize::from(value as u8)];
        let (mut far_left, mut left) = (current[0], current[1]);
        let (mut top_left, mut top) = (above[1], above[2]);
        let current = &mut current[BORDER..][..width];
        let above = &above[BORDER + 1..][..width];
        let far_above = &above_that[BORDER..][..width];
        for (x, ((sample, &top_right), &far_top)) in current.iter_mut().zip(above).zip(far_above).enumerate() {
            let context = quantize(0, left - top_left)
                + quantize(1, top_left - top)
                + quantize(2, top - top_right)
                + quantize(3, far_left - left)
                + quantize(4, far_top - top);
            let predicted = if self.is_signed {
                let [left, top, top_left] = [left, top, top_left].map(|sample| (sample ^ SIGN_16) - SIGN_16);
                median(left, top, left + top - top_left)
            } else {
                median(left, top, left + top - top_left)
            };
            let value = differences.next(context.unsigned_abs() as usize, width - x);
            let sign = context >> (i32::BITS - 1);
            let value = (value ^ sign).wrapping_sub(sign);
            *sample = predicted.wrapping_add(value) & mask;
            (far_left, left) = (left, *sample);
            (top_left, top) = (top, top_right);
        }
    }
}

enum Source<'a> {
    Range(RangeCoder<'a>),
    Golomb(GolombCoder<'a>),
}

impl Source<'_> {
    fn is_overread(&self, length: usize) -> bool {
        match self {
            Self::Range(coder) => coder.position() > length + MAX_OVERREAD,
            Self::Golomb(coder) => coder.reader.is_overread(),
        }
    }

    fn rest(&self, length: usize) -> usize {
        match self {
            Self::Range(coder) => length.saturating_sub(coder.position()),
            Self::Golomb(coder) => coder.reader.remaining() / 8,
        }
    }
}

fn read_row(source: &mut Source<'_>, decoder: &RowDecoder<'_>, contexts: &mut Contexts, rows: &mut Rows) {
    with_avx2!(
        read_row_with(source: &mut Source<'_>, decoder: &RowDecoder<'_>, contexts: &mut Contexts, rows: &mut Rows)
    );
}

#[inline(always)]
fn read_row_with(source: &mut Source<'_>, decoder: &RowDecoder<'_>, contexts: &mut Contexts, rows: &mut Rows) {
    match (source, contexts) {
        (Source::Range(coder), Contexts::Range(states)) => {
            decoder.decode(rows, &mut RangeDifferences { coder, states });
        }
        (Source::Golomb(coder), Contexts::Golomb(states)) => {
            coder.start_row();
            decoder.decode(rows, &mut GolombDifferences { coder, states });
        }
        _ => {}
    }
}

/// Reads the samples of a slice behind its header. `samples` keeps the rows before an error.
pub(super) fn decode<'a>(
    mut coder: RangeCoder<'a>,
    data: &'a [u8],
    parameters: &'a Parameters,
    header: &Header,
    memory: &mut Memory,
    areas: &[Area],
    samples: &mut SliceSamples,
) -> Result<(), &'static str> {
    let bits = parameters.bits + u32::from(parameters.is_rgb);
    let mut source = if parameters.coder == Coder::Range {
        coder.set_transitions(&parameters.transitions);
        Source::Range(coder)
    } else {
        let start = if parameters.version == Version::Three {
            coder.finish()
        } else {
            coder.position() - 1
        };
        Source::Golomb(GolombCoder::new(data.get(start..).ok_or(CUT)?, bits))
    };
    let decoders = header.table_sets.map(|index| RowDecoder {
        tables: &parameters.table_sets[index],
        bits,
        is_signed: !parameters.is_rgb && bits == 16,
    });
    let mut rows: Vec<_> = areas.iter().map(|area| Rows::new(area.width)).collect();
    if parameters.is_rgb {
        for _ in 0..areas[0].height {
            if interrupt::requested() {
                return Err(interrupt::STOPPED);
            }
            for (area, rows) in areas.iter().zip(&mut rows) {
                rows.advance();
                read_row(&mut source, &decoders[area.kind], &mut memory.kinds[area.kind], rows);
            }
            if source.is_overread(data.len()) {
                return Err(CUT);
            }
            let [luma, blue, red] = [0, 1, 2].map(|plane: usize| rows[plane].samples());
            samples.write_rgb([luma, blue, red], parameters);
            if let Some(extra) = rows.get(EXTRA_OF_RGB) {
                samples.write(EXTRA_OF_RGB, extra.samples());
            }
        }
    } else {
        for (plane, (area, rows)) in areas.iter().zip(&mut rows).enumerate() {
            if let Source::Golomb(coder) = &mut source {
                coder.start_plane();
            }
            for _ in 0..area.height {
                if interrupt::requested() {
                    return Err(interrupt::STOPPED);
                }
                rows.advance();
                read_row(&mut source, &decoders[area.kind], &mut memory.kinds[area.kind], rows);
                if source.is_overread(data.len()) {
                    return Err(CUT);
                }
                samples.write(plane, rows.samples());
            }
        }
    }
    if parameters.version == Version::Three && source.rest(data.len()) > MAX_REST {
        return Err(REST);
    }
    Ok(())
}
