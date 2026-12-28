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
const PLAIN_LEVEL: i32 = 8;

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

fn read_level(reader: &mut BitReader<'_>, books: &Books7, last: Level) -> Result<Level, Fault> {
    match books.levels.read_signed(reader) {
        PLAIN_LEVEL => Ok(Some(reader.bits(6) as i16)),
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

/// Reads a frame into `out`, which is silent before.
pub(super) fn read(
    reader: &mut BitReader<'_>,
    form: Form,
    last: &mut LastLevels,
    noise: &mut Noise,
    out: &mut Bands,
) -> Result<(), Fault> {
    let books = Books7::get();
    let bands = usize::from(form.highest_band) + 1;
    let mut quantizers = [[0; CHANNELS]; BANDS];
    let mut is_joined = [false; BANDS];
    for band in 0..bands {
        for channel in 0..CHANNELS {
            quantizers[band][channel] = match band.checked_sub(1) {
                None => reader.bits(4) as Quantizer,
                Some(below) => read_quantizer(reader, books, quantizers[below][channel])?,
            };
        }
        is_joined[band] = form.may_join && quantizers[band] != [0; CHANNELS] && reader.bit();
    }
    let coded = || {
        let every = (0..bands).flat_map(|band| (0..CHANNELS).map(move |channel| (band, channel)));
        every.filter(|&(band, channel)| quantizers[band][channel] != 0)
    };
    let mut shared = [[[false; PARTS - 1]; CHANNELS]; BANDS];
    for (band, channel) in coded() {
        shared[band][channel] = sharing(books.sharing.read(reader));
    }
    let mut levels = [[Levels::default(); CHANNELS]; BANDS];
    for (band, channel) in coded() {
        let levels = &mut levels[band][channel];
        let last = &mut last[band][channel];
        levels[0] = read_level(reader, books, *last)?;
        for (part, is_shared) in shared[band][channel].into_iter().enumerate() {
            levels[part + 1] = if is_shared {
                levels[part]
            } else {
                read_level(reader, books, levels[part])?
            };
        }
        *last = levels[PARTS - 1];
    }
    for (band, channel) in coded() {
        let mut values = [0; SLOTS];
        let quantizer = quantizers[band][channel];
        read_samples(reader, books, quantizer, noise, &mut values);
        out.set(channel, band, quantizer, levels[band][channel], &values);
    }
    for band in (0..bands).filter(|&band| is_joined[band]) {
        out.separate(band);
    }
    Ok(())
}
