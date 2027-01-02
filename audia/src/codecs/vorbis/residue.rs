//! The fine structure of the spectrum: vectors that are added up in several passes.
#![expect(
    clippy::indexing_slicing,
    reason = "indexes come from tables that the setup has checked"
)]

use alloc::vec::Vec;

use super::{
    Fault, MAX_TABLE_VALUES,
    codebook::{AT_ONCE, Codebook},
};
use crate::{low_bits::LowBitReader, simd};

const PASSES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// The values of a vector are spread over the partition.
    Spread,
    /// They follow each other.
    Dense,
    /// The same with the channels mixed value by value.
    Mixed,
}

#[derive(Debug)]
pub(super) struct Residue {
    kind: Kind,
    begin: usize,
    end: usize,
    partition: usize,
    class_book: usize,
    /// The book for each pass, first by class.
    books: Vec<[Option<usize>; PASSES]>,
}

impl Residue {
    pub(super) fn parse(reader: &mut LowBitReader<'_>, books: &[Codebook]) -> Result<Self, Fault> {
        let kind = match reader.bits(16) {
            0 => Kind::Spread,
            1 => Kind::Dense,
            2 => Kind::Mixed,
            _ => return Err("a residue of an unknown kind"),
        };
        let begin = reader.bits(24) as usize;
        let end = reader.bits(24) as usize;
        let partition = reader.bits(24) as usize + 1;
        let class_count = reader.bits(6) + 1;
        let class_book = reader.bits(8) as usize;
        let passes: Vec<_> = (0..class_count)
            .map(|_| {
                let low = reader.bits(3);
                let high = if reader.bit() { reader.bits(5) } else { 0 };
                high << 3 | low
            })
            .collect();
        let mut read_books =
            |passes: u32| core::array::from_fn(|pass| (passes >> pass & 1 == 1).then(|| reader.bits(8) as usize));
        let residue = Self {
            kind,
            begin,
            end,
            partition,
            class_book,
            books: passes.into_iter().map(&mut read_books).collect(),
        };
        let is_usable = |&book: &usize| {
            let book = books.get(book);
            book.is_some_and(|book| book.has_vectors() && partition.is_multiple_of(book.dimensions))
        };
        let has_classes = books.get(class_book).is_some_and(|book| book.dimensions > 0);
        if begin > end || !has_classes || !residue.books.iter().flatten().flatten().all(is_usable) {
            return Err("a residue has values that make no sense");
        }
        Ok(residue)
    }

    /// Adds to the spectra of the channels, those that are `None` are silent. `room` is kept between calls.
    pub(super) fn read(
        &self,
        reader: &mut LowBitReader<'_>,
        books: &[Codebook],
        spectra: &mut [Option<&mut [f32]>],
        room: &mut Room,
    ) -> Result<(), Fault> {
        let count = spectra.len();
        let Some(len) = spectra.iter().flatten().map(|spectrum| spectrum.len()).next() else {
            return Ok(());
        };
        if self.kind != Kind::Mixed {
            return self.read_channels(reader, books, spectra, &mut room.classes);
        }
        if let [Some(only)] = spectra {
            return self.read_channels(reader, books, &mut [Some(only)], &mut room.classes);
        }
        room.mixed.clear();
        room.mixed.resize(len * count, 0.0);
        self.read_channels(reader, books, &mut [Some(&mut room.mixed)], &mut room.classes)?;
        if let [Some(first), Some(second)] = spectra {
            let pairs = room.mixed.as_chunks().0;
            for ((first, second), &pair) in first.iter_mut().zip(second.iter_mut()).zip(pairs) {
                [*first, *second] = pair;
            }
            return Ok(());
        }
        for (channel, spectrum) in spectra.iter_mut().enumerate() {
            if let Some(spectrum) = spectrum {
                let values = room.mixed.iter().skip(channel).step_by(count);
                spectrum.iter_mut().zip(values).for_each(|(to, from)| *to = *from);
            }
        }
        Ok(())
    }

    #[expect(
        clippy::use_self,
        reason = "the macro makes a function of its own, which knows no `Self`"
    )]
    fn read_channels(
        &self,
        reader: &mut LowBitReader<'_>,
        books: &[Codebook],
        spectra: &mut [Option<&mut [f32]>],
        classes: &mut Vec<u8>,
    ) -> Result<(), Fault> {
        let this = self;
        simd::dispatch!(
            Residue::read_with_copy,
            (
                this: &Residue,
                reader: &mut LowBitReader<'_>,
                books: &[Codebook],
                spectra: &mut [Option<&mut [f32]>],
                classes: &mut Vec<u8>
            ) -> Result<(), Fault>
        )
    }

    #[inline(always)]
    fn read_with_copy(
        &self,
        reader: &mut LowBitReader<'_>,
        books: &[Codebook],
        spectra: &mut [Option<&mut [f32]>],
        classes: &mut Vec<u8>,
    ) -> Result<(), Fault> {
        // A copy stays in registers.
        let mut local = *reader;
        let result = self.read_passes(&mut local, books, spectra, classes);
        *reader = local;
        result
    }

    #[inline(always)]
    fn read_passes(
        &self,
        reader: &mut LowBitReader<'_>,
        books: &[Codebook],
        spectra: &mut [Option<&mut [f32]>],
        classes: &mut Vec<u8>,
    ) -> Result<(), Fault> {
        let len = spectra
            .iter()
            .flatten()
            .map(|spectrum| spectrum.len())
            .next()
            .unwrap_or(0);
        let (begin, end) = (self.begin.min(len), self.end.min(len));
        let partitions = (end - begin) / self.partition;
        let class_book = &books[self.class_book];
        let group = class_book.dimensions;
        classes.clear();
        classes.resize((partitions + group).min(MAX_TABLE_VALUES) * spectra.len(), 0);
        let stride = classes.len() / spectra.len().max(1);

        for pass in 0..PASSES {
            if pass > 0 && self.books.iter().all(|books| books[pass].is_none()) {
                continue;
            }
            for first in (0..partitions).step_by(group) {
                if pass == 0 {
                    for channel in (0..spectra.len()).filter(|&channel| spectra[channel].is_some()) {
                        let mut choice = class_book.read(reader)? as usize;
                        for class in classes[channel * stride + first..][..group].iter_mut().rev() {
                            *class = (choice % self.books.len()) as u8;
                            choice /= self.books.len();
                        }
                        if reader.is_overrun() {
                            return Ok(());
                        }
                    }
                }
                for index in first..partitions.min(first + group) {
                    let start = begin + index * self.partition;
                    for (channel, spectrum) in spectra.iter_mut().enumerate() {
                        let Some(spectrum) = spectrum else {
                            continue;
                        };
                        let class = usize::from(classes[channel * stride + index]);
                        if let Some(book) = self.books[class][pass] {
                            let part = &mut spectrum[start..start + self.partition];
                            if !self.read_partition(reader, &books[book], part)? {
                                return Ok(());
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// False at the end of the packet, which may come anywhere; what is missing then counts as zero.
    #[inline(always)]
    fn read_partition(&self, reader: &mut LowBitReader<'_>, book: &Codebook, part: &mut [f32]) -> Result<bool, Fault> {
        if self.kind == Kind::Spread {
            let step = part.len() / book.dimensions;
            for first in 0..step {
                let vector = book.read_vector(reader)?;
                if reader.is_overrun() {
                    return Ok(false);
                }
                let values = part.iter_mut().skip(first).step_by(step);
                values.zip(vector).for_each(|(to, value)| *to += value);
            }
            return Ok(true);
        }
        // The usual sizes, for each of which the compiler unrolls the loop.
        match book.dimensions {
            2 => return add_vectors::<2>(reader, book, part),
            4 => return add_vectors::<4>(reader, book, part),
            8 => return add_vectors::<8>(reader, book, part),
            _ => {}
        }
        for part in part.chunks_exact_mut(book.dimensions) {
            let vector = book.read_vector(reader)?;
            if reader.is_overrun() {
                return Ok(false);
            }
            part.iter_mut().zip(vector).for_each(|(to, value)| *to += value);
        }
        Ok(true)
    }
}

#[inline(always)]
fn add_vectors<const N: usize>(
    reader: &mut LowBitReader<'_>,
    book: &Codebook,
    part: &mut [f32],
) -> Result<bool, Fault> {
    let (groups, rest) = part.as_chunks_mut::<N>().0.as_chunks_mut::<AT_ONCE>();
    for group in groups {
        let add = |index: usize, vector: &[f32; N]| {
            for (to, value) in group[index].iter_mut().zip(vector) {
                *to += value;
            }
        };
        if !book.read_vectors(reader, add)? {
            return Ok(false);
        }
    }
    for part in rest {
        let vector = book.read_vector(reader)?;
        if reader.is_overrun() {
            return Ok(false);
        }
        for (to, value) in part.iter_mut().zip(vector) {
            *to += value;
        }
    }
    Ok(true)
}

/// Memory for the work on one packet.
#[derive(Debug, Default)]
pub(super) struct Room {
    classes: Vec<u8>,
    mixed: Vec<f32>,
}
