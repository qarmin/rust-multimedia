//! LZW of GIF: codes from the low bits up, as wide as the table needs, at most 12 bits.

use super::corrupt;
use crate::{Result, prelude::*};

pub(super) const MAX_WIDTH: u32 = 12;
pub(super) const TABLE_LEN: usize = 1 << MAX_WIDTH;
/// Codes that fit the bits of one refill.
const CODES_PER_REFILL: usize = 4;
/// What a refill makes of the number of bits at hand, together with the lowest three that it had.
const REFILLED: u32 = u64::BITS - u8::BITS;
/// Bytes of a string kept in its table entry.
const HEAD: usize = 8;
const WIDE: usize = 32;
/// What one round of the fast loop may write behind the last pixel.
const SLACK: usize = CODES_PER_REFILL * TABLE_LEN + WIDE;
/// Pixels to make room for at first, for each byte of data and at least.
const FIRST_RATIO: usize = 16;
const FIRST_PIXELS: usize = 1 << 16;

/// How the image data ended.
pub(super) enum LzwEnd {
    /// With as many pixels as asked for.
    Full,
    /// With an end code, before the last `unread` bytes.
    Code { unread: usize },
}

/// A string: its first bytes, and where the whole of it stands in the output.
#[derive(Clone, Copy, Default)]
struct Entry {
    head: u64,
    from: u32,
    len: u16,
}

impl Entry {
    /// The string and the byte after it, which has to be `next` in the output as well.
    fn extended(self, next: u8) -> Self {
        let len = usize::from(self.len);
        let byte = if len < HEAD { u64::from(next) << (8 * len) } else { 0 };
        Self {
            head: self.head | byte,
            from: self.from,
            len: self.len + 1,
        }
    }

    /// Writes the string at `pos` with up to [`WIDE`] bytes of garbage after it.
    #[inline(always)]
    fn write(self, out: &mut [u8], pos: usize) {
        out[pos..pos + HEAD].copy_from_slice(&self.head.to_le_bytes());
        let len = usize::from(self.len);
        if len <= HEAD {
            return;
        }
        // a string may reach into its own copy, `len - 1` bytes on, so the steps grow only with its length
        let from = self.from as usize;
        for at in (HEAD..WIDE).step_by(HEAD) {
            out.copy_within(from + at..from + at + HEAD, pos + at);
        }
        let mut at = WIDE;
        while at < len {
            out.copy_within(from + at..from + at + WIDE, pos + at);
            at += WIDE;
        }
    }
}

/// Replaces `out` by at most `pixels` pixels. With `lenient`, a code that cannot be right repeats the one before it: the codes after it are read correctly again from the next clear code on.
pub(super) fn lzw_fill(data: &[u8], min_code: u8, pixels: usize, out: &mut Vec<u8>, lenient: bool) -> Result<LzwEnd> {
    out.clear();
    if !(1..=11).contains(&min_code) {
        return Err(corrupt("bad LZW code size"));
    }
    *out = vec![0; first_room(data.len(), pixels) + SLACK];
    let mut pos = 0;
    let end = fill(data, min_code, pixels, out, &mut pos, lenient);
    out.truncate(pos.min(pixels));
    end
}

fn first_room(data_len: usize, pixels: usize) -> usize {
    pixels.min(data_len.saturating_mul(FIRST_RATIO).max(FIRST_PIXELS))
}

fn fill(
    data: &[u8],
    min_code: u8,
    pixels: usize,
    out: &mut Vec<u8>,
    written: &mut usize,
    lenient: bool,
) -> Result<LzwEnd> {
    let clear = 1usize << min_code;
    let end = clear + 1;
    // the last entry takes what would follow a full table
    let mut table = vec![Entry::default(); TABLE_LEN + 1];
    let table: &mut [Entry; TABLE_LEN + 1] = table.as_mut_array().ok_or_else(|| corrupt("LZW table"))?;
    for (i, entry) in table[..clear].iter_mut().enumerate() {
        entry.head = u64::from(i as u8);
        entry.len = 1;
    }
    let mut pos = 0;
    let (mut width, mut next, mut previous) = (u32::from(min_code) + 1, end + 1, None::<Entry>);
    let (mut bits, mut nbits, mut at) = (0u64, 0u32, 0usize);
    while pos < pixels {
        if pos + SLACK > out.len() {
            let room = (pos * 2).max(FIRST_PIXELS).min(pixels);
            out.resize(room + SLACK, 0);
        }
        if let Some(mut prev) = previous {
            let room = out.len() - SLACK;
            'fast: while pos <= room
                && pos < pixels
                && let Some(word) = data.get(at..at + 8)
            {
                bits |= u64::from_le_bytes(core::array::from_fn(|i| word[i])) << nbits;
                at += ((u64::BITS - 1 - nbits) / u8::BITS) as usize;
                nbits |= REFILLED;
                for _ in 0..CODES_PER_REFILL {
                    let code = (bits & ((1 << width) - 1)) as usize;
                    if code.wrapping_sub(clear) < 2 || code > next {
                        break 'fast;
                    }
                    bits >>= width;
                    nbits -= width;
                    // the code may be the one that it completes, whose last byte is its first
                    table[next] = prev.extended(prev.head as u8);
                    let entry = table[code];
                    table[next].head = prev.extended(entry.head as u8).head;
                    entry.write(out, pos);
                    prev = Entry {
                        from: pos as u32,
                        ..entry
                    };
                    pos += usize::from(entry.len);
                    next += usize::from(next < TABLE_LEN);
                    width += u32::from(next == 1 << width && width < MAX_WIDTH);
                }
            }
            previous = Some(prev);
            if pos >= pixels || pos > room {
                continue;
            }
        }
        *written = pos;
        while nbits < width {
            let Some(&b) = data.get(at) else {
                return Err(corrupt("truncated LZW data").with_kind(crate::ErrorKind::Truncated));
            };
            bits |= u64::from(b) << nbits;
            nbits += 8;
            at += 1;
        }
        let mut code = (bits & ((1 << width) - 1)) as usize;
        bits >>= width;
        nbits -= width;
        if code == clear {
            (width, next, previous) = (u32::from(min_code) + 1, end + 1, None);
            continue;
        }
        if code == end {
            let unread = data.len() - at + (nbits / 8) as usize;
            if !lenient || unread <= 1 {
                return Ok(LzwEnd::Code { unread });
            }
            code = usize::MAX;
        }
        let entry = if let Some(prev) = previous {
            if code > next && !lenient {
                return Err(corrupt("LZW code out of range"));
            }
            let first = if code < next { table[code].head } else { prev.head };
            table[next] = prev.extended(first as u8);
            let entry = if code > next { prev } else { table[code] };
            next += usize::from(next < TABLE_LEN);
            width += u32::from(next == 1 << width && width < MAX_WIDTH);
            entry
        } else {
            if code >= clear && !lenient {
                return Err(corrupt("bad first LZW code"));
            }
            table[if code < clear { code } else { 0 }]
        };
        entry.write(out, pos);
        previous = Some(Entry {
            from: pos as u32,
            ..entry
        });
        pos += usize::from(entry.len);
    }
    *written = pos;
    Ok(LzwEnd::Full)
}

#[cfg(test)]
mod tests {
    use super::{super::encode_lzw::lzw_encode, *};

    /// Writes one code for each pixel and never clears the table.
    fn single_pixels(pixels: &[u8], min_code: u8) -> Vec<u8> {
        let (mut out, mut bits, mut count) = (Vec::new(), 0u32, 0u32);
        let mut width = u32::from(min_code) + 1;
        let end = (1u32 << min_code) + 1;
        let codes = pixels.iter().map(|&p| u32::from(p)).chain([end]);
        for (entries, code) in codes.enumerate() {
            bits |= code << count;
            count += width;
            while count >= 8 {
                out.push(bits as u8);
                bits >>= 8;
                count -= 8;
            }
            if entries > 0 && end as usize + 1 + entries == 1 << width && width < MAX_WIDTH {
                width += 1;
            }
        }
        out.push(bits as u8);
        out
    }

    fn decoded(data: &[u8], min_code: u8, pixels: usize) -> Vec<u8> {
        let mut out = Vec::new();
        assert!(matches!(
            lzw_fill(data, min_code, pixels, &mut out, false),
            Ok(LzwEnd::Full)
        ));
        out
    }

    #[test]
    fn strings_of_every_length_and_distance() {
        for period in (1..40).chain([63, 64, 65, 200]) {
            for len in [1, 2, 31, 33, 500, 70_000] {
                let pixels: Vec<u8> = (0..len).map(|i| (i % period) as u8).collect();
                assert_eq!(
                    decoded(&lzw_encode(&pixels, 8), 8, len),
                    pixels,
                    "period {period}, {len} pixels"
                );
            }
        }
    }

    #[test]
    fn a_full_table_stays() {
        for min_code in 2..=8 {
            let pixels: Vec<u8> = (0..30_000u32)
                .map(|i| ((i * i) >> 7) as u8 & ((1 << min_code) - 1))
                .collect();
            let data = single_pixels(&pixels, min_code);
            assert_eq!(decoded(&data, min_code, pixels.len()), pixels, "code size {min_code}");
        }
    }

    #[test]
    fn data_that_ends_early_keeps_its_pixels() {
        let pixels: Vec<u8> = (0..9000u32).map(|i| ((i * i) >> 5) as u8).collect();
        let data = lzw_encode(&pixels, 8);
        for cut in [0, 1, 2, 9, 1000, data.len() - 3] {
            let mut out = Vec::new();
            assert!(lzw_fill(&data[..cut], 8, pixels.len(), &mut out, false).is_err());
            assert!(
                pixels.starts_with(&out) && out.len() + 10 >= cut / 2,
                "{cut}: {}",
                out.len()
            );
        }
    }
}
