//! BMP files whose headers are lost: the samples have no compression, so the picture is there as soon as the length of a row, the bytes of a pixel and
//! the first row are known. Rows end with the file, whatever is missing in front of them.

use super::{FILE_HEADER, dib_with_file_header, is_dib, le32, put_u32};
use crate::{Description, codecs::row_len::row_len, prelude::*};

const INFO_HEADER: usize = 40;
const COLOURS_USED: usize = FILE_HEADER + 32;
const TABLE: usize = FILE_HEADER + INFO_HEADER;
const TABLE_ENTRY: usize = 4;
const MOST_COLOURS: usize = 256;
/// Offsets of the samples behind headers of 40, 108 and 124 bytes and behind the three masks.
const USUAL_STARTS: [usize; 4] = [TABLE, 122, 138, 66];
/// Some programs write two more bytes at the end.
const TRAILING: [usize; 2] = [0, 2];

/// Both three and four bytes fit into it.
const PIXEL_CYCLE: usize = 12;
const MOST_PADDING: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
enum PixelBytes {
    One = 1,
    Three = 3,
    Four = 4,
}

/// The file with new headers; `None` when the samples do not look like rows of a picture.
pub(crate) fn headless(bytes: &[u8]) -> Option<(Vec<u8>, Description)> {
    if let Some(dib) = (0..=FILE_HEADER)
        .filter_map(|at| bytes.get(at..))
        .find(|dib| is_dib(dib))
    {
        return Some((dib_with_file_header(dib).ok()?, Description::Stored));
    }
    let row_len = row_len(bytes)?;
    let (samples, table) = samples_and_table(bytes, row_len);
    let pixel = pixel_bytes(samples, row_len)?;
    let table = (pixel == PixelBytes::One).then(|| table.map_or_else(gray_table, <[u8]>::to_vec));
    let padding = padding(samples, row_len, pixel);
    let width = (row_len - padding) / pixel as usize;
    let file = with_headers(
        samples,
        width,
        samples.len() / row_len,
        pixel,
        &table.unwrap_or_default(),
    )?;
    Some((file, Description::Guessed))
}

/// The whole rows, and the colour table when it is still in front of them.
fn samples_and_table(bytes: &[u8], row_len: usize) -> (&[u8], Option<&[u8]>) {
    let used = le32(bytes, COLOURS_USED).map_or(0, |used| used as usize);
    let with_table = [used, MOST_COLOURS]
        .into_iter()
        .filter(|used| (1..=MOST_COLOURS).contains(used))
        .map(|used| TABLE + used * TABLE_ENTRY);
    for start in USUAL_STARTS.into_iter().chain(with_table) {
        for trailing in TRAILING {
            let Some(samples) = bytes.len().checked_sub(trailing).and_then(|end| bytes.get(start..end)) else {
                continue;
            };
            if samples.len().is_multiple_of(row_len) {
                let table = &bytes[TABLE.min(start)..start];
                let is_table = !USUAL_STARTS.contains(&start)
                    && table
                        .as_chunks::<TABLE_ENTRY>()
                        .0
                        .iter()
                        .all(|entry| entry[TABLE_ENTRY - 1] == 0);
                return (samples, is_table.then_some(table));
            }
        }
    }
    (&bytes[bytes.len() % row_len..], None)
}

/// How neighbouring bytes differ.
#[derive(Default)]
struct Steps {
    /// Mean difference to the byte one to four places later.
    at: [f32; 5],
    /// The same to the next one, by the place in the cycle.
    by_place: [f32; PIXEL_CYCLE],
}

impl Steps {
    fn of(samples: &[u8], row_len: usize) -> Self {
        let (mut at, mut by_place) = ([0u64; 5], [0u64; PIXEL_CYCLE]);
        for row in samples.chunks_exact(row_len) {
            for (start, part) in row.as_chunks::<PIXEL_CYCLE>().0.iter().enumerate() {
                for (distance, sum) in at.iter_mut().enumerate().skip(1) {
                    let later = row[start * PIXEL_CYCLE + distance..].iter();
                    *sum += part
                        .iter()
                        .zip(later)
                        .map(|(a, b)| u64::from(a.abs_diff(*b)))
                        .sum::<u64>();
                }
                let next = row[start * PIXEL_CYCLE + 1..].iter();
                for (sum, (a, b)) in by_place.iter_mut().zip(part.iter().zip(next)) {
                    *sum += u64::from(a.abs_diff(*b));
                }
            }
        }
        Self {
            at: at.map(|sum| sum as f32),
            by_place: by_place.map(|sum| sum as f32),
        }
    }

    /// The least and the most that a place in pixels of `size` bytes has, 1 being the mean.
    fn unevenness(&self, size: usize) -> (f32, f32) {
        let mean = self.by_place.iter().sum::<f32>().max(1.0) / size as f32;
        (0..size)
            .map(|place| self.by_place.iter().skip(place).step_by(size).sum::<f32>() / mean)
            .fold((f32::MAX, 0.0), |(least, most), sum| (least.min(sum), most.max(sum)))
    }

    /// Whether pixels hold the same value in all of their bytes, as gray ones do.
    fn repeats(&self, size: usize) -> bool {
        const SAME: f32 = 0.2;
        const ONLY_BETWEEN_PIXELS: f32 = 0.8;
        let (least, most) = self.unevenness(size);
        least < SAME && most > size as f32 * ONLY_BETWEEN_PIXELS
    }
}

/// `None` for pixels of two bytes, whose colours cannot be told apart.
fn pixel_bytes(samples: &[u8], row_len: usize) -> Option<PixelBytes> {
    /// What a distance of whole pixels may have of the difference that the distances around it lead to.
    const SAME_CHANNEL: f32 = 0.93;
    const UNEVEN: f32 = 0.8;
    /// A fourth byte that never changes.
    const MUCH_CLOSER: f32 = 0.3;
    const CLEARLY_MORE: f32 = 2.0;
    const TWO_BYTES: f32 = 0.7;
    let steps = Steps::of(samples, row_len);
    let [_, one, two, three, four] = steps.at;
    let [three_apart, four_apart] = [3, 4].map(|size| {
        let (least, most) = steps.unevenness(size);
        most - least
    });
    let is_four = four < three * SAME_CHANNEL && four_apart > UNEVEN || four < three.min(two) * MUCH_CLOSER;
    let is_three = three < f32::midpoint(two, four) * SAME_CHANNEL
        || three_apart > UNEVEN && three_apart > four_apart * CLEARLY_MORE;
    if is_four || steps.repeats(4) {
        Some(PixelBytes::Four)
    } else if is_three || steps.repeats(3) {
        Some(PixelBytes::Three)
    } else if two < one.min(three) * TWO_BYTES {
        None
    } else {
        Some(PixelBytes::One)
    }
}

/// The zeros that fill every row up to a multiple of four bytes, unless the picture itself ends with black.
fn padding(samples: &[u8], row_len: usize, pixel: PixelBytes) -> usize {
    /// Rows of a damaged part among which others are not empty.
    const DAMAGED_SHARE: usize = 8;
    let rows = samples.len() / row_len;
    let is_empty = |from_end: usize| {
        let used = (1..=rows).filter(|row| samples[row * row_len - from_end] != 0).count();
        used * DAMAGED_SHARE <= rows
    };
    let empty = (1..=row_len.min(MOST_PADDING + 1))
        .take_while(|&from_end| is_empty(from_end))
        .count();
    let padding = if empty > MOST_PADDING { 0 } else { empty };
    match pixel {
        PixelBytes::Four => 0,
        PixelBytes::One => padding,
        PixelBytes::Three => match row_len % 3 {
            0 if padding == MOST_PADDING => MOST_PADDING,
            rest => rest,
        },
    }
}

fn gray_table() -> Vec<u8> {
    (0..=u8::MAX).flat_map(|value| [value, value, value, 0]).collect()
}

fn with_headers(samples: &[u8], width: usize, height: usize, pixel: PixelBytes, table: &[u8]) -> Option<Vec<u8>> {
    const DOTS_PER_METRE: u32 = 2835;
    let start = TABLE + table.len();
    let len = u32::try_from(start + samples.len()).ok()?;
    let mut out = Vec::with_capacity(start + samples.len());
    out.extend_from_slice(b"BM");
    for value in [len, 0, start as u32, INFO_HEADER as u32] {
        put_u32(&mut out, value);
    }
    put_u32(&mut out, u32::try_from(width).ok()?);
    put_u32(&mut out, u32::try_from(height).ok()?);
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(pixel as u16 * 8).to_le_bytes());
    let colours = (table.len() / TABLE_ENTRY) as u32;
    for value in [0, samples.len() as u32, DOTS_PER_METRE, DOTS_PER_METRE, colours, 0] {
        put_u32(&mut out, value);
    }
    out.extend_from_slice(table);
    out.extend_from_slice(samples);
    Some(out)
}
