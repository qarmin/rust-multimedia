//! The strips of a file without its directory: every compressed one tells where it ends, and the next one follows.

use core::ops::Range;

use super::super::{
    DEFLATE, LZW,
    lzw::{self, End},
    rebase::begins_well,
};
use crate::prelude::*;

/// Strips that decode to fewer bytes are taken for something else.
const SHORTEST: usize = 64;
const FIRST_GUESS: usize = 1 << 16;
/// Bytes that are kept to find the form of the pixels.
const MOST_SAMPLES: usize = 1 << 24;
/// Some programs begin strips at even offsets.
const MOST_PADDING: usize = 3;
/// How much may be decoded in search of the next good strip, next to the size of the file.
const MOST_WORK: u64 = 64;
const WORK_OF_ATTEMPT: u64 = 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Compression {
    Lzw,
    Deflate,
}

impl Compression {
    pub(super) const fn tag_value(self) -> u64 {
        match self {
            Self::Lzw => LZW,
            Self::Deflate => DEFLATE,
        }
    }
}

struct Strip {
    place: Range<usize>,
    len: usize,
    is_whole: bool,
}

pub(super) struct Strips {
    pub(super) places: Vec<Range<usize>>,
    /// Bytes of every strip but the last one.
    pub(super) len: usize,
    pub(super) last_len: usize,
    /// Whether the last strip, and with it the only one, has all of its rows.
    pub(super) is_last_whole: bool,
    /// The first bytes of them all.
    pub(super) samples: Vec<u8>,
}

struct Decoded {
    bytes: Vec<u8>,
    /// Where the strip ends, `None` when it is damaged or cut.
    used: Option<usize>,
}

fn inflated(data: &[u8], expected: usize, most: usize) -> Decoded {
    use miniz_oxide::inflate::{
        TINFLStatus,
        core::{DecompressorOxide, decompress, inflate_flags},
    };
    let flags = inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER | inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
    let mut state = DecompressorOxide::new();
    let mut bytes = vec![0; expected.min(most)];
    let (mut read, mut written) = (0, 0);
    loop {
        let (status, used, made) = decompress(&mut state, &data[read..], &mut bytes, written, flags);
        read += used;
        written += made;
        if status != TINFLStatus::HasMoreOutput || bytes.len() >= most {
            bytes.truncate(written);
            let used = (status == TINFLStatus::Done).then_some(read);
            return Decoded { bytes, used };
        }
        bytes.resize(bytes.len().saturating_mul(2).min(most), 0);
    }
}

fn unpacked(data: &[u8], expected: usize, most: usize) -> Decoded {
    let mut expected = expected.min(most);
    loop {
        let (bytes, end) = lzw::decode_to_end(data, expected);
        if end != End::Full || expected >= most {
            let used = match end {
                End::Code { used } => Some(used),
                End::BadCode | End::NoMoreData | End::Full => None,
            };
            return Decoded { bytes, used };
        }
        expected = expected.saturating_mul(2).min(most);
    }
}

struct Search<'a> {
    data: &'a [u8],
    compression: Compression,
    most: usize,
    work: u64,
}

impl Search<'_> {
    fn begins_at(&self, at: usize) -> bool {
        self.data
            .get(at..)
            .is_some_and(|data| begins_well(self.compression.tag_value(), data) == Some(true))
    }

    fn strip(&mut self, at: usize, expected: Option<usize>, most: usize) -> Decoded {
        // one more byte shows that the code for the end is missing
        let guess = expected.map_or(FIRST_GUESS, |len| len + 1);
        let decoded = match self.compression {
            Compression::Deflate => inflated(&self.data[at..], guess, most),
            Compression::Lzw => unpacked(&self.data[at..], guess, most),
        };
        self.work = self.work.saturating_sub(decoded.bytes.len() as u64 + WORK_OF_ATTEMPT);
        decoded
    }

    /// The next place at which a whole strip begins.
    fn next_good(&mut self, from: usize, len: Option<usize>) -> Option<usize> {
        let mut at = from;
        while self.work > 0 {
            at = (at..self.data.len()).find(|&at| self.begins_at(at))?;
            let decoded = self.strip(at, len, len.map_or(self.most, |len| len + 1));
            let is_right = |found: usize| len.map_or(found >= SHORTEST, |len| found == len);
            if decoded.used.is_some() && is_right(decoded.bytes.len()) {
                return Some(at);
            }
            at += 1;
        }
        None
    }

    /// All strips from `at` on.
    fn all(&mut self, start: usize) -> Vec<Strip> {
        let mut strips: Vec<Strip> = Vec::new();
        let mut total = 0;
        let mut known = None;
        let mut next = Some(start);
        while let Some(at) = next {
            let decoded = self.strip(at, known, self.most);
            total += decoded.bytes.len();
            if total > self.most {
                break;
            }
            let (end, is_whole) = match decoded.used {
                Some(used) if decoded.bytes.len() >= SHORTEST => {
                    let end = at + used;
                    known = Some(decoded.bytes.len());
                    next = (end..=end + MOST_PADDING).find(|&at| self.begins_at(at));
                    (end, true)
                }
                _ => {
                    next = self.next_good(at + 1, known);
                    (next.unwrap_or(self.data.len()), false)
                }
            };
            strips.push(Strip {
                place: at..end,
                len: decoded.bytes.len(),
                is_whole,
            });
        }
        strips
    }
}

/// The part of the strips that belongs to the largest picture: all as long as the first one, but the last, which can be shorter.
fn of_one_picture(strips: &[Strip]) -> Option<(Range<usize>, usize)> {
    let mut best: Option<(Range<usize>, usize)> = None;
    let mut first = 0;
    while let Some(strip) = strips.get(first) {
        if !strip.is_whole {
            first += 1;
            continue;
        }
        let is_same = |next: &&Strip| !next.is_whole || next.len == strip.len;
        let end = first + strips[first..].iter().take_while(is_same).count();
        let with_last = end + usize::from(strips.get(end).is_some_and(|last| last.len < strip.len));
        if best
            .as_ref()
            .is_none_or(|(range, len)| (with_last - first) * strip.len > range.len() * len)
        {
            best = Some((first..with_last, strip.len));
        }
        first = end;
    }
    let Some((mut range, len)) = best else {
        // the only one is cut
        return strips.first().map(|strip| (0..1, strip.len));
    };
    while range.start > 0 && !strips[range.start - 1].is_whole {
        range.start -= 1;
    }
    Some((range, len))
}

/// `None` when nothing at `start` decodes.
pub(super) fn strips(data: &[u8], start: usize, compression: Compression, most: usize) -> Option<Strips> {
    let mut search = Search {
        data,
        compression,
        most,
        work: (data.len() as u64).saturating_mul(MOST_WORK),
    };
    if !search.begins_at(start) {
        return None;
    }
    let all = search.all(start);
    let (range, len) = of_one_picture(&all)?;
    let picture = &all[range];
    let last = picture.last()?;
    let mut samples = Vec::new();
    for strip in picture {
        if samples.len() >= MOST_SAMPLES {
            break;
        }
        let at = samples.len();
        samples.extend_from_slice(&search.strip(strip.place.start, Some(len), most).bytes);
        if picture.len() > 1 && !core::ptr::eq(strip, last) {
            samples.resize(at + len, 0);
        }
    }
    (samples.len() >= SHORTEST).then(|| Strips {
        places: picture.iter().map(|strip| strip.place.clone()).collect(),
        len,
        last_len: last.len.min(len),
        is_last_whole: last.is_whole,
        samples,
    })
}
