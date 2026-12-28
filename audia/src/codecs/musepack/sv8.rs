//! Frames of version 8. The first one of a packet needs nothing of the packets before.

#![expect(clippy::indexing_slicing, reason = "all indexes are those of arrays of fixed size")]

use super::{
    CHANNELS, Fault,
    books::{Books8, Codebook},
    frame::{Bands, Level, Levels, NOISE, Noise, PARTS, Quantizer, SLOTS, largest},
    header::Form,
    sv7::sharing,
};
use crate::{bits::BitReader, codecs::synthesis::BANDS};

/// A number of bands or a quantizer that gets too large begins from the start again.
const BAND_COUNTS: usize = BANDS + 1;
const QUANTIZERS: Quantizer = 17;
const MOST_QUANTIZER: Quantizer = 15;
/// Up to this one the quantizer of the next band has a code of its own.
const LOW_QUANTIZER: Quantizer = 2;
/// From this one on only the upper 8 bits of a sample have a code.
const FIRST_WITH_LOW_BITS: Quantizer = 9;
/// Changes of levels are stored so much larger, and levels too.
const CHANGE_OFFSET: i32 = 31;
const LEVEL_OFFSET: i32 = 6;
const LEVEL_BITS: u32 = 7;
/// Stand for large changes, which are this one and 6 bits more.
const LARGE_INSIDE: u8 = 31;
const LARGE_BETWEEN: u8 = 64;
const LARGE_CHANGE: i32 = 64;
/// Samples of quantizer 1 for which their number is told.
const GROUP: usize = SLOTS / 2;

/// `n` over `k`, for up to 32 bands of which at most half are chosen.
const CHOICES: [[u32; BANDS + 1]; BANDS / 2 + 1] = {
    let mut choices = [[0; BANDS + 1]; BANDS / 2 + 1];
    choices[0] = [1; BANDS + 1];
    let mut k = 1;
    while k < choices.len() {
        let mut n = 1;
        while n < choices[k].len() {
            choices[k][n] = choices[k][n - 1] + choices[k - 1][n - 1];
            n += 1;
        }
        k += 1;
    }
    choices
};

/// A number below `count`; the lowest ones take a bit less.
fn below(reader: &mut BitReader<'_>, count: u32) -> u32 {
    let Some(bits) = count.saturating_sub(1).checked_ilog2() else {
        return 0;
    };
    let short_codes = (2 << bits) - count;
    let number = reader.bits(bits) as u32;
    if number < short_codes {
        number
    } else {
        (number << 1 | u32::from(reader.bit())) - short_codes
    }
}

/// Which `chosen` of `count` are meant, the first one in the highest of `count` bits.
fn choice(reader: &mut BitReader<'_>, chosen: usize, count: usize) -> u32 {
    /// The table of libmpcdec has no entry for this one, so all of its codes have the same length.
    const EVEN: (usize, usize) = (BANDS / 2, BANDS);
    const EVEN_BITS: u32 = 30;
    let is_few = 2 * chosen <= count;
    let mut left = if is_few { chosen } else { count - chosen };
    let mut code = if (left, count) == EVEN {
        reader.bits(EVEN_BITS) as u32
    } else {
        below(reader, CHOICES[left][count])
    };
    let mut bits = 0;
    for index in (0..count).rev() {
        if left == 0 {
            break;
        }
        let without = CHOICES[left][index];
        if code >= without {
            code -= without;
            bits |= 1 << index;
            left -= 1;
        }
    }
    if is_few { bits } else { !bits }
}

/// What the next frame of a packet goes on from.
#[derive(Debug, Default)]
pub(super) struct Packet {
    /// `None` in front of the first frame.
    bands: Option<usize>,
    /// `None` until the first level of a band was read.
    last: [[Level; CHANNELS]; BANDS],
}

fn read_quantizer(reader: &mut BitReader<'_>, books: &Books8, above: Quantizer) -> Quantizer {
    let book = &books.quantizers[usize::from(above > LOW_QUANTIZER)];
    let quantizer = above + Quantizer::from(book.read(reader));
    if quantizer > MOST_QUANTIZER {
        quantizer - QUANTIZERS
    } else {
        quantizer
    }
}

fn read_change(reader: &mut BitReader<'_>, book: &Codebook, large: u8, last: i16) -> i16 {
    let change = match book.read(reader) {
        code if code == large => LARGE_CHANGE + reader.bits(6) as i32,
        code => code.into(),
    };
    // Counted from the lowest level it has 7 bits.
    let level = (i32::from(last) + LEVEL_OFFSET + change - CHANGE_OFFSET) & ((1 << LEVEL_BITS) - 1);
    (level - LEVEL_OFFSET) as i16
}

/// Which of the bands with sound hold the middle and the difference of both channels.
fn read_joined(reader: &mut BitReader<'_>, quantizers: &[[Quantizer; CHANNELS]; BANDS]) -> [bool; BANDS] {
    let has_sound = |band: &usize| quantizers[*band] != [0; CHANNELS];
    let count = (0..BANDS).filter(has_sound).count();
    let joined = below(reader, count as u32 + 1) as usize;
    let mut bits = match joined {
        0 => 0,
        _ if joined == count => u32::MAX,
        _ => choice(reader, joined, count),
    };
    let mut is_joined = [false; BANDS];
    for band in (0..BANDS).rev().filter(has_sound) {
        is_joined[band] = bits & 1 != 0;
        bits >>= 1;
    }
    is_joined
}

fn read_samples(
    reader: &mut BitReader<'_>,
    books: &Books8,
    quantizer: Quantizer,
    noise: &mut Noise,
    values: &mut [i32; SLOTS],
) {
    /// A sum of the last samples, of which older ones count less, above this one chooses the other code.
    fn limit(quantizer: Quantizer) -> u32 {
        match quantizer {
            2 | 6 => 3,
            5 => 1,
            7 => 4,
            _ => 8,
        }
    }
    let limit = limit(quantizer);
    let mut loudness = 2 * limit;
    match quantizer {
        NOISE => noise.fill(values),
        1 => {
            for values in values.as_chunks_mut::<GROUP>().0 {
                let count = usize::from(books.counts.read(reader));
                let places = match count {
                    0 => 0,
                    GROUP => u32::MAX,
                    _ => choice(reader, count, GROUP),
                };
                for (index, value) in values.iter_mut().enumerate() {
                    if places >> (GROUP - 1 - index) & 1 != 0 {
                        *value = if reader.bit() { 1 } else { -1 };
                    }
                }
            }
        }
        2 => {
            for values in values.as_chunks_mut::<3>().0 {
                let code = i32::from(books.triples[usize::from(loudness > limit)].read(reader));
                *values = [code % 5 - 2, code / 5 % 5 - 2, code / 25 - 2];
                loudness = loudness / 2 + values.iter().map(|value| value.unsigned_abs()).sum::<u32>();
            }
        }
        3 | 4 => {
            let book = &books.pairs[usize::from(quantizer == 4)];
            for values in values.as_chunks_mut::<2>().0 {
                let pair = book.read(reader).cast_signed();
                *values = [i32::from(pair << 4 >> 4), i32::from(pair >> 4)];
            }
        }
        FIRST_WITH_LOW_BITS.. => {
            let low_bits = (quantizer - FIRST_WITH_LOW_BITS).unsigned_abs();
            for value in values {
                let high = i32::from(books.high.read(reader));
                *value = (high << low_bits | reader.bits(low_bits) as i32) - largest(quantizer);
            }
        }
        _ => {
            let books = &books.samples[(quantizer - 5).unsigned_abs() as usize];
            for value in values {
                *value = books[usize::from(loudness > limit)].read_signed(reader);
                loudness = loudness / 2 + value.unsigned_abs();
            }
        }
    }
}

impl Packet {
    fn read_bands(&mut self, reader: &mut BitReader<'_>, books: &Books8, form: Form) -> Result<usize, Fault> {
        let most = usize::from(form.highest_band) + 1;
        let bands = match self.bands {
            None => below(reader, most as u32 + 1) as usize,
            Some(last) => (last + usize::from(books.bands.read(reader))) % BAND_COUNTS,
        };
        if bands > most {
            return Err("a frame of Musepack has too many bands");
        }
        self.bands = Some(bands);
        Ok(bands)
    }

    fn read_levels(
        &mut self,
        reader: &mut BitReader<'_>,
        books: &Books8,
        (band, channel): (usize, usize),
        shared: [bool; PARTS - 1],
    ) -> Levels {
        let last = &mut self.last[band][channel];
        let mut level = match *last {
            None => (reader.bits(LEVEL_BITS) as i32 - LEVEL_OFFSET) as i16,
            Some(last) => read_change(reader, &books.levels_between, LARGE_BETWEEN, last),
        };
        let mut levels = [Some(level); PARTS];
        for (next, is_shared) in levels[1..].iter_mut().zip(shared) {
            if !is_shared {
                level = read_change(reader, &books.levels_inside, LARGE_INSIDE, level);
            }
            *next = Some(level);
        }
        *last = Some(level);
        levels
    }

    /// Reads the next frame into `out`, which is silent before.
    pub(super) fn read(
        &mut self,
        reader: &mut BitReader<'_>,
        form: Form,
        noise: &mut Noise,
        out: &mut Bands,
    ) -> Result<(), Fault> {
        let books = Books8::get();
        let bands = self.read_bands(reader, books, form)?;
        let mut quantizers = [[0; CHANNELS]; BANDS];
        let mut above = [0; CHANNELS];
        for quantizers in quantizers[..bands].iter_mut().rev() {
            for (quantizer, above) in quantizers.iter_mut().zip(&mut above) {
                *above = read_quantizer(reader, books, *above);
                *quantizer = *above;
            }
        }
        let is_joined = if form.may_join && bands > 0 {
            read_joined(reader, &quantizers)
        } else {
            [false; BANDS]
        };
        let mut shared = [[[false; PARTS - 1]; CHANNELS]; BANDS];
        for (shared, quantizers) in shared.iter_mut().zip(&quantizers) {
            match quantizers.map(|quantizer| quantizer != 0) {
                [false, false] => {}
                [true, true] => {
                    let code = books.sharing[1].read(reader);
                    *shared = [sharing(code >> 2), sharing(code)];
                }
                [first, _] => shared[usize::from(!first)] = sharing(books.sharing[0].read(reader)),
            }
        }
        let coded = || {
            let every = (0..bands).flat_map(|band| (0..CHANNELS).map(move |channel| (band, channel)));
            every.filter(|&(band, channel)| quantizers[band][channel] != 0)
        };
        let mut levels = [[Levels::default(); CHANNELS]; BANDS];
        for (band, channel) in coded() {
            levels[band][channel] = self.read_levels(reader, books, (band, channel), shared[band][channel]);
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_has_the_right_number_of_bits() {
        let data: Vec<u8> = (0..4000_u32).map(|index| ((index * index * 151) >> 7) as u8).collect();
        let mut reader = BitReader::new(&data);
        for count in 2..=BANDS {
            for chosen in 1..count {
                if (chosen, count) == (BANDS / 2, BANDS) {
                    continue;
                }
                let bits = choice(&mut reader, chosen, count);
                let used = u32::MAX >> (BANDS - count);
                assert_eq!((bits & used).count_ones() as usize, chosen, "{chosen} of {count}");
            }
        }
        assert!(!reader.is_overrun());
    }
}
