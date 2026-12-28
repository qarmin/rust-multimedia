//! Frames of version 7, whose levels go on from the frame before.

#![expect(clippy::indexing_slicing, reason = "all indexes are those of arrays of fixed size")]

use super::{
    CHANNELS, Fault,
    books::Books7,
    frame::{
        Bands, FIRST_PLAIN, Level, Levels, MOST_QUANTIZER, NOISE, Noise, PARTS, Quantizer, SLOTS, checked_level,
        largest,
    },
    header::Form,
};
use crate::{bits::BitReader, codecs::synthesis::BANDS};

/// Stand for a value that is written out.
const PLAIN_QUANTIZER: i32 = 4;
pub(super) const PLAIN_LEVEL: i32 = 8;
pub(super) const PLAIN_LEVEL_BITS: u32 = 6;

/// The last level of every band and channel.
pub(super) type LastLevels = [[Level; CHANNELS]; BANDS];

/// Whether the second part has the level of the first one, and the third that of the second.
pub(super) const fn sharing(code: u8) -> [bool; PARTS - 1] {
    [code & 2 != 0, code & 1 != 0]
}

fn read_quantizer(reader: &mut BitReader<'_>, books: &Books7, below: Quantizer) -> Result<Quantizer, Fault> {
    let quantizer = match books.quantizers.read_signed(reader) {
        PLAIN_QUANTIZER => reader.bits(4) as Quantizer,
        change => below + change,
    };
    if (NOISE..=MOST_QUANTIZER).contains(&quantizer) {
        Ok(quantizer)
    } else {
        Err("a band of Musepack is coded in a way that there is not")
    }
}

pub(super) fn read_level(reader: &mut BitReader<'_>, books: &Books7, last: Level) -> Result<Level, Fault> {
    match books.levels.read_signed(reader) {
        PLAIN_LEVEL => Ok(Some(reader.bits(PLAIN_LEVEL_BITS) as i16)),
        change => last.map(|last| checked_level(i32::from(last) + change)).transpose(),
    }
}

fn read_samples(
    reader: &mut BitReader<'_>,
    books: &Books7,
    quantizer: Quantizer,
    noise: &mut Noise,
    values: &mut [i32; SLOTS],
) {
    match quantizer {
        NOISE => noise.fill(values),
        FIRST_PLAIN.. => {
            for value in values {
                *value = reader.bits(quantizer as u32 - 1) as i32 - largest(quantizer);
            }
        }
        _ => {
            let book = &books.samples[(quantizer - 1).unsigned_abs() as usize][usize::from(reader.bit())];
            match quantizer {
                1 => {
                    for values in values.as_chunks_mut::<3>().0 {
                        let code = i32::from(book.read(reader));
                        *values = [code % 3 - 1, code / 3 % 3 - 1, code / 9 - 1];
                    }
                }
                2 => {
                    for values in values.as_chunks_mut::<2>().0 {
                        let code = i32::from(book.read(reader));
                        *values = [code % 5 - 2, code / 5 - 2];
                    }
                }
                _ => {
                    for value in values {
                        *value = book.read_signed(reader);
                    }
                }
            }
        }
    }
}

/// What stands in front of the levels of a frame.
pub(super) struct Shape {
    bands: usize,
    quantizers: [[Quantizer; CHANNELS]; BANDS],
    is_joined: [bool; BANDS],
    shared: [[[bool; PARTS - 1]; CHANNELS]; BANDS],
}

impl Shape {
    pub(super) fn read(reader: &mut BitReader<'_>, form: Form) -> Result<Self, Fault> {
        let books = Books7::get();
        let mut shape = Self {
            bands: usize::from(form.highest_band) + 1,
            quantizers: [[0; CHANNELS]; BANDS],
            is_joined: [false; BANDS],
            shared: [[[false; PARTS - 1]; CHANNELS]; BANDS],
        };
        let quantizers = &mut shape.quantizers;
        for band in 0..shape.bands {
            for channel in 0..CHANNELS {
                quantizers[band][channel] = match band.checked_sub(1) {
                    None => reader.bits(4) as Quantizer,
                    Some(below) => read_quantizer(reader, books, quantizers[below][channel])?,
                };
            }
            shape.is_joined[band] = form.may_join && quantizers[band] != [0; CHANNELS] && reader.bit();
        }
        for band in 0..shape.bands {
            for channel in 0..CHANNELS {
                if shape.quantizers[band][channel] != 0 {
                    shape.shared[band][channel] = sharing(books.sharing.read(reader));
                }
            }
        }
        Ok(shape)
    }

    /// Bands and channels that are not silent, in the order of the file.
    pub(super) fn coded(&self) -> impl Iterator<Item = (usize, usize)> {
        let every = (0..self.bands).flat_map(|band| (0..CHANNELS).map(move |channel| (band, channel)));
        every.filter(move |&(band, channel)| self.quantizers[band][channel] != 0)
    }

    /// The levels of a band, of which `last` is the one before.
    pub(super) fn read_levels(
        &self,
        reader: &mut BitReader<'_>,
        (band, channel): (usize, usize),
        last: &mut Level,
    ) -> Result<Levels, Fault> {
        let books = Books7::get();
        let mut levels = Levels::default();
        levels[0] = read_level(reader, books, *last)?;
        for (part, is_shared) in self.shared[band][channel].into_iter().enumerate() {
            levels[part + 1] = if is_shared {
                levels[part]
            } else {
                read_level(reader, books, levels[part])?
            };
        }
        *last = levels[PARTS - 1];
        Ok(levels)
    }
}

/// Reads a frame into `out`, which is silent before.
pub(super) fn read(
    reader: &mut BitReader<'_>,
    form: Form,
    last: &mut LastLevels,
    noise: &mut Noise,
    out: &mut Bands,
) -> Result<(), Fault> {
    let books = Books7::get();
    let shape = Shape::read(reader, form)?;
    let mut levels = [[Levels::default(); CHANNELS]; BANDS];
    for (band, channel) in shape.coded() {
        levels[band][channel] = shape.read_levels(reader, (band, channel), &mut last[band][channel])?;
    }
    for (band, channel) in shape.coded() {
        let mut values = [0; SLOTS];
        let quantizer = shape.quantizers[band][channel];
        read_samples(reader, books, quantizer, noise, &mut values);
        out.set(channel, band, quantizer, levels[band][channel], &values);
    }
    for band in (0..shape.bands).filter(|&band| shape.is_joined[band]) {
        out.separate(band);
    }
    Ok(())
}
