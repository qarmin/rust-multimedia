//! Files that lost or gained bytes, or whose first bytes are destroyed: everything behind the damage is at another offset than the directory says. The file is put together again with all of it where it belongs.

use core::ops::Range;

use super::{
    DEFLATE, DEFLATE_OLD, JPEG, LZMA, LZW, UNCOMPRESSED, WEBP, ZSTD,
    ifd::{Variant, find_directory},
};
use crate::{codecs::realign::sample_difference, prelude::*};

pub(super) const IMAGE_WIDTH: u16 = 256;
pub(super) const BITS_PER_SAMPLE: u16 = 258;
pub(super) const COMPRESSION: u16 = 259;
pub(super) const STRIP_OFFSETS: u16 = 273;
pub(super) const SAMPLES_PER_PIXEL: u16 = 277;
pub(super) const STRIP_SIZES: u16 = 279;
const TILE_WIDTH: u16 = 322;
const TILE_OFFSETS: u16 = 324;
const TILE_SIZES: u16 = 325;
pub(super) const SHORT: u16 = 3;
pub(super) const LONG: u16 = 4;
pub(super) const LONG8: u16 = 16;
/// Programs write the values that do not fit into a directory next to it.
const NEAR: usize = 1 << 16;
/// Rows this far from each other still look alike.
const NEAR_ROWS: usize = 4;
/// More strips than any real file has; a damaged count is not followed.
const MOST_CHUNKS: usize = 1 << 20;
/// Zeros put in for lost bytes are at most this many times the file, as a wrong offset in a damaged file could ask for any number.
const MOST_LOST: usize = 4;
const LARGEST_SAMPLE_BITS: u64 = 64;

struct Reader<'a> {
    data: &'a [u8],
    variant: Variant,
}

pub(super) fn number(data: &[u8], at: usize, size: usize, little: bool) -> Option<u64> {
    let bytes = data.get(at..at.checked_add(size)?)?;
    let join = |sum: u64, &byte: &u8| sum << 8 | u64::from(byte);
    Some(if little {
        bytes.iter().rev().fold(0, join)
    } else {
        bytes.iter().fold(0, join)
    })
}

impl Reader<'_> {
    fn number(&self, at: usize, size: usize) -> Option<u64> {
        number(self.data, at, size, self.variant.little)
    }
}

#[derive(Clone, Copy)]
struct Field {
    count: usize,
    size: usize,
    /// Where the field of the value is, and whether it holds an offset instead of the value.
    at: usize,
    is_outside: bool,
}

struct Directory<'a> {
    reader: Reader<'a>,
    at: usize,
    fields: Vec<(u16, Field)>,
}

impl<'a> Directory<'a> {
    fn find(data: &'a [u8], variant: Variant) -> Option<Self> {
        let at = find_directory(data, variant, 0, 1, &|_| false)?;
        let reader = Reader { data, variant };
        let (count_size, entry_size) = variant.sizes();
        let word = if variant.big { 8 } else { 4 };
        let fields = (0..reader.number(at, count_size)? as usize)
            .filter_map(|n| {
                let entry = at + count_size + n * entry_size;
                let size = match reader.number(entry + 2, 2)? as u16 {
                    SHORT => 2,
                    LONG => 4,
                    LONG8 => 8,
                    _ => return None,
                };
                let count = usize::try_from(reader.number(entry + 4, word)?).ok()?;
                let field = Field {
                    count,
                    size,
                    at: entry + 4 + word,
                    is_outside: count.saturating_mul(size) > word,
                };
                Some((reader.number(entry, 2)? as u16, field))
            })
            .collect();
        Some(Self { reader, at, fields })
    }

    fn field(&self, tag: u16) -> Option<Field> {
        self.fields.iter().find(|&&(t, _)| t == tag).map(|&(_, field)| field)
    }

    fn end(&self) -> usize {
        let (count_size, entry_size) = self.reader.variant.sizes();
        self.at + count_size + self.fields.len() * entry_size
    }

    fn word(&self) -> usize {
        if self.reader.variant.big { 8 } else { 4 }
    }

    /// The values of `field` when everything outside of the directory is `shift` bytes behind the offsets that lead to it.
    fn values(&self, field: Field, shift: i64) -> Option<Vec<u64>> {
        let from = if field.is_outside {
            let stored = i64::try_from(self.reader.number(field.at, self.word())?).ok()?;
            usize::try_from(stored.checked_add(shift)?).ok()?
        } else {
            field.at
        };
        let end = from.checked_add(field.count.checked_mul(field.size)?)?;
        if field.count > MOST_CHUNKS || end > self.reader.data.len() {
            return None;
        }
        (0..field.count)
            .map(|n| self.reader.number(from + n * field.size, field.size))
            .collect()
    }

    fn value(&self, tag: u16) -> Option<u64> {
        self.values(self.field(tag).filter(|field| !field.is_outside)?, 0)?
            .first()
            .copied()
    }

    /// Offsets and sizes of the strips or tiles, when they follow each other as they do in a file.
    fn chunks(&self, shift: i64) -> Option<Vec<Range<u64>>> {
        let (offsets, sizes) = match (self.field(TILE_OFFSETS), self.field(TILE_SIZES)) {
            (Some(offsets), Some(sizes)) => (offsets, sizes),
            _ => (self.field(STRIP_OFFSETS)?, self.field(STRIP_SIZES)?),
        };
        let (offsets, sizes) = (self.values(offsets, shift)?, self.values(sizes, shift)?);
        if offsets.is_empty() || offsets.len() != sizes.len() || offsets[0] < 8 {
            return None;
        }
        let chunks: Vec<Range<u64>> = offsets
            .iter()
            .zip(&sizes)
            .map(|(&from, &size)| Some(from..from.checked_add(size)?))
            .collect::<Option<_>>()?;
        let follow = chunks.array_windows().all(|[one, next]| one.end <= next.start);
        (follow && sizes.iter().all(|&size| size > 0)).then_some(chunks)
    }

    fn is_consistent(&self, shift: i64) -> bool {
        let Some(chunks) = self.chunks(shift) else { return false };
        let bits_agree = self.field(BITS_PER_SAMPLE).is_none_or(|field| {
            let bits = self.values(field, shift).unwrap_or_default();
            let first = bits.first().filter(|bits| (1..=LARGEST_SAMPLE_BITS).contains(*bits));
            first.is_some_and(|first| bits.iter().all(|bits| bits == first))
        });
        // when the directory is in front, the end of the file may be missing
        let is_in_front = shift == 0 && chunks[0].start > self.at as u64;
        let end = i64::try_from(chunks[chunks.len() - 1].end).ok();
        let is_there = end
            .and_then(|end| end.checked_add(shift))
            .is_some_and(|end| end <= self.reader.data.len() as i64);
        bits_agree && (is_in_front || is_there)
    }

    /// How far the directory and all around it are from where the file says they are. Without values outside of the directory nothing but the pointer in the header tells.
    fn shift(&self) -> Option<i64> {
        let stored = Variant::of(self.reader.data)
            .and_then(|_| {
                self.reader
                    .number(if self.reader.variant.big { 8 } else { 4 }, self.word())
            })
            .and_then(|stored| i64::try_from(stored).ok());
        let by_header = stored.map(|stored| self.at as i64 - stored);
        if let Some(shift) = by_header.filter(|&shift| self.is_consistent(shift)) {
            return Some(shift);
        }
        // the longest list is the hardest to find by chance
        let (_, list) = self
            .fields
            .iter()
            .filter(|(_, field)| field.is_outside)
            .max_by_key(|(_, field)| field.count.saturating_mul(field.size))?;
        let stored = i64::try_from(self.reader.number(list.at, self.word())?).ok()?;
        let first = self
            .at
            .saturating_sub(list.count.saturating_mul(list.size).saturating_add(NEAR));
        let nearest = (first..self.at).rev().chain(self.end()..self.end() + NEAR);
        nearest
            .filter_map(|place| (place as i64).checked_sub(stored))
            .find(|&shift| self.is_consistent(shift))
    }

    /// Where the directory begins in the file as it was.
    fn stored_at(&self, shift: i64) -> Option<u64> {
        u64::try_from(self.at as i64 - shift).ok()
    }
}

/// How the data of a strip begins, as far as its compression has a sign.
pub(super) fn begins_well(compression: u64, data: &[u8]) -> Option<bool> {
    Some(match compression {
        DEFLATE | DEFLATE_OLD => {
            matches!(data, [method, flags, ..] if method & 15 == 8 && u16::from_be_bytes([*method, *flags]).is_multiple_of(31))
        }
        // the code that empties the table, in either order of bits
        LZW => matches!(data, [0x80, next, ..] if next & 0x80 == 0) || matches!(data, [0, 1, ..]),
        JPEG => data.starts_with(&[0xFF, 0xD8]),
        ZSTD => data.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]),
        LZMA => data.starts_with(&[0xFD, b'7', b'z']),
        WEBP => data.starts_with(b"RIFF"),
        _ => return None,
    })
}

fn from_offset(data: &[u8], at: i64) -> &[u8] {
    usize::try_from(at)
        .ok()
        .and_then(|at| data.get(at..))
        .unwrap_or_default()
}

/// The first chunk behind the damage, as its offset in the undamaged file.
fn first_moved_chunk(data: &[u8], chunks: &[Range<u64>], compression: u64, shift: i64) -> Option<u64> {
    let fits = |at: i64| begins_well(compression, from_offset(data, at));
    let mut misfits = 0_i64;
    let (mut best, mut first) = (0, 0);
    for (n, chunk) in chunks.iter().enumerate() {
        let (stays, moved) = (fits(chunk.start as i64)?, fits(chunk.start as i64 + shift)?);
        misfits += i64::from(moved) - i64::from(stays);
        if misfits < best {
            (best, first) = (misfits, n + 1);
        }
    }
    Some(
        chunks
            .get(first)
            .map_or_else(|| chunks[chunks.len() - 1].end, |chunk| chunk.start),
    )
}

/// The first whole row behind the damage of uncompressed samples: it fits to the last one in front of the damage, and the rows in between do not go on on either side.
fn first_moved_row(data: &[u8], chunks: &[Range<u64>], row_len: usize, shift: i64) -> Option<u64> {
    let rows: Vec<i64> = chunks
        .iter()
        .flat_map(|chunk| (chunk.start..chunk.end).step_by(row_len))
        .map(|at| at as i64)
        .collect();
    let row = |at: i64| {
        usize::try_from(at)
            .ok()
            .and_then(|at| data.get(at..at.checked_add(row_len)?))
    };
    let difference = |a: i64, b: i64| {
        let worst = u64::from(u8::MAX) * row_len as u64;
        row(a).zip(row(b)).map_or(worst, |(a, b)| sample_difference(a, b)) as i64
    };
    let lost = usize::try_from(-shift).unwrap_or(0).div_ceil(row_len);
    // `above` is the last row in front of the damage, `lost` rows and the damaged one follow
    let gain = |above: usize| {
        let below = above + 1 + lost;
        // the damage lies anywhere in a row, so the break can show in the next one only
        let front = |n: usize| difference(rows[n], rows[n + 1]);
        let back = |n: usize| difference(rows[n] + shift, rows[n + 1] + shift);
        let breaks = front(above).max(front(above + 1)) + back(below - 1).max(back((below - 1).max(1) - 1));
        let usual = front(above - 1) + back(below);
        let seam = if lost <= NEAR_ROWS {
            difference(rows[above], rows[below] + shift) * 2
        } else {
            0
        };
        seam + usual - breaks
    };
    let seam = (1..rows.len().saturating_sub(3 + lost)).min_by_key(|&above| gain(above));
    let best = seam
        .filter(|&above| gain(above) < 0)
        .map(|above| rows[above + 1 + lost]);
    // nothing in the first or behind the last row can be compared
    u64::try_from(best.or_else(|| rows.first().copied())?).ok()
}

/// The file with everything where its directory says, `None` when nothing is moved or the directory is lost.
pub(crate) fn rebased(data: &[u8]) -> Option<Vec<u8>> {
    let known = Variant::of(data);
    let guessed = [true, false]
        .into_iter()
        .flat_map(|little| [false, true].map(|big| Variant { little, big }));
    let variants: Vec<Variant> = known.map_or_else(|| guessed.collect(), |variant| vec![variant]);
    let (directory, shift) = variants.into_iter().find_map(|variant| {
        let directory = Directory::find(data, variant)?;
        let shift = directory.shift()?;
        Some((directory, shift))
    })?;
    let chunks = directory.chunks(shift)?;
    let compression = directory.value(COMPRESSION).unwrap_or(UNCOMPRESSED);
    let at = directory.stored_at(shift)?;
    if shift == 0 && known.is_some() {
        let shift = shift_behind_directory(&directory, &chunks, compression)?;
        let moved = first_moved_chunk(data, &chunks, compression, shift)?;
        return put_together(data, directory.reader.variant, at, usize::try_from(moved).ok()?, shift);
    }
    let moved = if shift == 0 || known.is_none() {
        // the damage is at the start
        chunks[0].start
    } else if compression == UNCOMPRESSED {
        let bits = directory
            .field(BITS_PER_SAMPLE)
            .map_or(Some(1), |field| Some(directory.values(field, shift)?[0]))?;
        let width = directory.value(TILE_WIDTH).or_else(|| directory.value(IMAGE_WIDTH))?;
        let samples = directory.value(SAMPLES_PER_PIXEL).unwrap_or(1);
        let row_len = width.checked_mul(samples)?.checked_mul(bits)?.div_ceil(8);
        let row_len = usize::try_from(row_len)
            .ok()
            .filter(|&len| len > 0 && len <= data.len())?;
        first_moved_row(data, &chunks, row_len, shift)?
    } else {
        first_moved_chunk(data, &chunks, compression, shift)?
    };
    put_together(data, directory.reader.variant, at, usize::try_from(moved).ok()?, shift)
}

/// How far the last chunk is from its place in a file that begins with its directory. A file that was only cut has nothing that begins there, and uncompressed samples do not tell.
fn shift_behind_directory(directory: &Directory<'_>, chunks: &[Range<u64>], compression: u64) -> Option<i64> {
    let data = directory.reader.data;
    let last = chunks.last().filter(|last| last.start > directory.at as u64)?;
    let shift = data.len() as i64 - i64::try_from(last.end).ok()?;
    let start = last.start as i64;
    if begins_well(compression, from_offset(data, start))? {
        return None;
    }
    // some programs end the file at an even offset
    [shift, shift - 1]
        .into_iter()
        .find(|shift| begins_well(compression, from_offset(data, start + shift)) == Some(true))
}

/// `at`: where the directory begins in the new file, `moved`: the first offset of the undamaged file whose bytes are `shift` bytes away from it.
fn put_together(data: &[u8], variant: Variant, at: u64, moved: usize, shift: i64) -> Option<Vec<u8>> {
    let distance = usize::try_from(shift.unsigned_abs()).ok()?;
    let mut out;
    if shift < 0 {
        if distance > data.len().saturating_mul(MOST_LOST) {
            return None;
        }
        let kept = moved.saturating_sub(distance).min(data.len());
        out = data[..kept].to_vec();
        out.resize(kept + distance, 0);
        out.extend_from_slice(&data[kept..]);
    } else {
        out = data.get(..moved)?.to_vec();
        out.extend_from_slice(data.get(moved.checked_add(distance)?..)?);
    }
    let Variant { little, big } = variant;
    let mut header = if little { b"II".to_vec() } else { b"MM".to_vec() };
    let mut put = |value: u64, size: usize| {
        let bytes = value.to_le_bytes();
        let bytes = &bytes[..size];
        if little {
            header.extend_from_slice(bytes);
        } else {
            header.extend(bytes.iter().rev());
        }
    };
    if big {
        put(43, 2);
        put(8, 2);
        put(0, 2);
        put(at, 8);
    } else {
        put(42, 2);
        put(at, 4);
    }
    out.get_mut(..header.len())?.copy_from_slice(&header);
    Some(out)
}
