//! Rows behind damage in the middle of a PNG. The codes fall into step again behind a wrong bit, and after a hole the next
//! block has codes of its own. The place follows from the end of the stream, which is the end of the picture, and with it
//! the place of everything that is copied from in front of the damage.
//!
//! A row that is stored without a look at the one above it comes back as it was. Others build on a row that is missing:
//! they are added to the last one that is known, so their details are right, but not their brightness.

use super::{
    super::unfilter,
    RawColor, RawPng,
    blocks::{Block, Counter, End, Inflate, Output, Start},
    walk,
};
use crate::prelude::*;

const ZLIB_HEADER_LEN: usize = 2;
/// The checksum behind the last block and a few bytes that some files have there.
const MOST_BEHIND: usize = 16;
/// How many times more than the whole stream may be decoded while searching.
const MOST_WORK: u64 = 24;
/// Bytes between two places that are remembered.
const MARK_DISTANCE: usize = 512;
const PAETH: u8 = 4;

/// A picture with rows from both sides of the damage.
pub(crate) struct Resumed {
    pub(crate) picture: RawPng,
    /// Whether a row shows something that was read.
    pub(crate) is_there: Vec<bool>,
}

/// The stream up to the first fault.
struct Front {
    bytes: Vec<u8>,
    most: usize,
    /// Places in the output and where their symbols are.
    marks: Vec<(usize, Start)>,
}

impl Output for Front {
    fn place(&mut self, bit: usize, block: &Block) {
        let is_far = |(at, _): &(usize, Start)| at + MARK_DISTANCE <= self.bytes.len();
        if self.marks.last().is_none_or(is_far) {
            let block = Some(block.clone());
            self.marks.push((self.bytes.len(), Start { bit, block }));
        }
    }

    fn literal(&mut self, byte: u8) -> bool {
        self.bytes.push(byte);
        self.bytes.len() <= self.most
    }

    fn copy(&mut self, len: usize, distance: usize) -> bool {
        let Some(from) = self.bytes.len().checked_sub(distance) else {
            return false;
        };
        for at in from..from + len {
            self.bytes.push(self.bytes[at]);
        }
        self.bytes.len() <= self.most
    }
}

/// The filtered rows, of which some bytes are not known.
struct Back<'a> {
    front: &'a [u8],
    bytes: Vec<u8>,
    is_known: Vec<bool>,
    /// Negative while the output lies in front of the picture, as that of a part that is there twice.
    at: i64,
    /// Output in front of this is not taken.
    trusted_from: usize,
}

impl<'a> Back<'a> {
    fn new(front: &'a [u8], len: usize) -> Self {
        Self {
            front,
            bytes: vec![0; len],
            is_known: vec![false; len],
            at: 0,
            trusted_from: 0,
        }
    }

    /// Only the front is known again, and the output goes to `at`.
    fn restart(&mut self, at: i64, trusted_from: usize) {
        let (known, rest) = self.bytes.split_at_mut(self.front.len());
        known.copy_from_slice(self.front);
        rest.fill(0);
        let (known, rest) = self.is_known.split_at_mut(self.front.len());
        known.fill(true);
        rest.fill(false);
        (self.at, self.trusted_from) = (at, trusted_from);
    }

    fn put(&mut self, byte: Option<u8>) {
        let at = usize::try_from(self.at).ok();
        if let Some(at) = at.filter(|at| (self.trusted_from..self.bytes.len()).contains(at)) {
            self.bytes[at] = byte.unwrap_or_default();
            self.is_known[at] = byte.is_some();
        }
        self.at += 1;
    }

    fn get(&self, at: i64) -> Option<u8> {
        let at = usize::try_from(at).ok()?;
        self.is_known.get(at)?.then(|| self.bytes[at])
    }
}

impl Output for Back<'_> {
    fn literal(&mut self, byte: u8) -> bool {
        self.put(Some(byte));
        true
    }

    fn copy(&mut self, len: usize, distance: usize) -> bool {
        for _ in 0..len {
            self.put(self.get(self.at - distance as i64));
        }
        true
    }
}

/// Looks for the filters in front of the rows: in any other place a byte is mostly too large for one.
struct Filters {
    row_len: i64,
    at: i64,
    /// Behind the last one that cannot be a filter.
    right_from: i64,
}

impl Output for Filters {
    fn literal(&mut self, byte: u8) -> bool {
        self.at += 1;
        if byte > PAETH && (self.at - 1) % self.row_len == 0 {
            self.right_from = self.at;
        }
        true
    }

    fn copy(&mut self, len: usize, _: usize) -> bool {
        self.at += len as i64;
        true
    }
}

/// The last part of the stream that can be decoded up to its end, and how many bytes it gives.
struct Tail {
    start: Start,
    bytes: u64,
}

struct Search<'a> {
    inflate: Inflate<'a>,
    /// Bytes of the whole picture.
    expected: u64,
    row_len: usize,
}

impl Search<'_> {
    fn count(&mut self, start: &Start) -> (u64, End) {
        let mut counter = self.counter();
        let end = self.inflate.run(start.clone(), false, &mut counter);
        (counter.bytes, end)
    }

    /// The tail from `start` on, or from the first block behind the last fault.
    fn tail(&mut self, start: Start) -> Option<Tail> {
        /// What only looks like a block ends long before.
        const REAL_PART: u64 = 128 * 1024;
        let fault = match self.count(&start) {
            (bytes, End::Clean { bit }) if self.inflate.is_near_end(bit, MOST_BEHIND) => {
                return Some(self.in_step(start, bytes));
            }
            (_, End::Fault(fault)) => fault,
            (_, End::Clean { bit } | End::Block { bit }) => Start { bit, block: None },
        };
        let mut from = fault.bit + 1;
        let mut faults = vec![fault];
        loop {
            let bit = self.inflate.find_block(from)?;
            let start = Start { bit, block: None };
            from = bit + 1;
            match self.count(&start) {
                (bytes, End::Clean { bit }) if self.inflate.is_near_end(bit, MOST_BEHIND) => {
                    return Some(self.with_end_of_block(&faults, Tail { start, bytes }));
                }
                // a part between two damages
                (bytes, End::Fault(fault)) => {
                    if bytes >= REAL_PART {
                        from = from.max(fault.bit);
                    }
                    faults.push(fault);
                }
                _ => {}
            }
        }
    }

    /// The tail that begins about at `start`, which decodes but may not be in step yet.
    fn in_step(&mut self, start: Start, bytes: u64) -> Tail {
        let mut counter = self.counter();
        let (End::Block { bit } | End::Clean { bit }) = self.inflate.run(start.clone(), true, &mut counter) else {
            return Tail { start, bytes };
        };
        let next = Tail {
            start: Start { bit, block: None },
            bytes: bytes - counter.bytes,
        };
        if start.block.is_none() {
            return Tail { start, bytes };
        }
        self.with_end_of_block(&[start], next)
    }

    /// The end of a block that has a fault can be read with its codes, when the damage is short.
    fn with_end_of_block(&mut self, faults: &[Start], tail: Tail) -> Tail {
        /// From one of them on the codes are in step.
        const STARTS: usize = 64;
        /// More than one of them can come from something that only looked like a block.
        const MOST_FAULTS: usize = 8;
        let near = faults.iter().rev().filter(|fault| fault.bit < tail.start.bit);
        for fault in near.filter(|fault| fault.block.is_some()).take(MOST_FAULTS) {
            let starts = (0..=STARTS).map(|skipped| Start {
                bit: fault.bit + skipped,
                block: fault.block.clone(),
            });
            // other codes that lead to the same end fell into step later
            let best = starts
                .filter_map(|start| {
                    let bytes = self.bytes_up_to(&start, tail.start.bit)? + tail.bytes;
                    let begin = self.expected as i64 - bytes as i64;
                    let mut filters = Filters {
                        row_len: self.row_len as i64,
                        at: begin,
                        right_from: begin,
                    };
                    self.inflate.run(start.clone(), true, &mut filters);
                    Some((filters.right_from, Tail { start, bytes }))
                })
                .min_by_key(|(right_from, _)| *right_from);
            if let Some((_, longer)) = best {
                return longer;
            }
        }
        tail
    }

    /// The bytes of the block from `start` on, if it ends at `end`.
    fn bytes_up_to(&mut self, start: &Start, end: usize) -> Option<u64> {
        let mut counter = self.counter();
        let found = self.inflate.run(start.clone(), true, &mut counter);
        matches!(found, End::Block { bit } | End::Clean { bit } if bit == end).then_some(counter.bytes)
    }

    /// Bytes that are there twice can make a stream longer than the picture.
    fn counter(&self) -> Counter {
        Counter {
            bytes: 0,
            most: self.expected.saturating_mul(2),
        }
    }
}

/// A row of the picture, or what is taken for it.
struct Row {
    bytes: Vec<u8>,
    is_exact: bool,
}

/// How samples are added to a row that is not exact.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Overflow {
    /// As the format does: right where the row above is right, as it is in drawings with their plain colours.
    Wraps,
    /// The most significant bytes stay at black or white. In a photo the sum hardly ever goes over the ends, so when it does,
    /// the row above was too dark or too bright, and this brings it nearer to the truth.
    Stops(Layout),
}

/// How the samples of a pixel are stored.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Layout {
    pixel_bytes: usize,
    sample_bytes: usize,
    /// Without the one for opacity.
    colors: usize,
}

/// The mean of every colour around every pixel, of the most significant bytes.
fn means(row: &[u8], layout: Layout) -> Vec<[i32; 3]> {
    const REACH: usize = 16;
    let sample = |pixel: &[u8], color: usize| i32::from(pixel[color * layout.sample_bytes]);
    let pixels: Vec<&[u8]> = row.chunks_exact(layout.pixel_bytes).collect();
    let mut sums = [0; 3];
    let mut count = 0;
    let mut means = Vec::with_capacity(pixels.len());
    for at in 0..pixels.len() + REACH {
        if let Some(pixel) = pixels.get(at) {
            count += 1;
            for (color, sum) in sums.iter_mut().enumerate().take(layout.colors) {
                *sum += sample(pixel, color);
            }
        }
        if let Some(pixel) = at.checked_sub(2 * REACH + 1).map(|at| pixels[at]) {
            count -= 1;
            for (color, sum) in sums.iter_mut().enumerate().take(layout.colors) {
                *sum -= sample(pixel, color);
            }
        }
        if at >= REACH {
            means.push(sums.map(|sum| sum / count));
        }
    }
    means
}

/// Errors only grow from row to row, so the colours are kept near those of the row above, and the brightness a little: the details
/// stay, without coloured stripes.
fn settle(row: &mut [u8], above: &[u8], layout: Layout) {
    const SHARE_OF_BRIGHTNESS: f32 = 0.3;
    let wanted = means(above, layout);
    let found = means(row, layout);
    for (pixel, (wanted, found)) in row.chunks_exact_mut(layout.pixel_bytes).zip(wanted.iter().zip(&found)) {
        let errors: [i32; 3] = core::array::from_fn(|color| wanted[color] - found[color]);
        let brightness = errors.iter().sum::<i32>() as f32 / layout.colors as f32;
        for (color, error) in errors.iter().enumerate().take(layout.colors) {
            let sample = &mut pixel[color * layout.sample_bytes];
            let change = *error as f32 - brightness * (1.0 - SHARE_OF_BRIGHTNESS);
            *sample = (f32::from(*sample) + change + 0.5) as u8;
        }
    }
}

/// A row out of its filtered bytes; those that are unknown are taken for no change.
fn unfiltered(kind: u8, bpp: usize, filtered: &[u8], is_known: &[bool], above: &Row, overflow: Overflow) -> Row {
    const LAST_WITHOUT_ABOVE: u8 = 1;
    let mut row = filtered.to_vec();
    let is_exact = (above.is_exact || kind <= LAST_WITHOUT_ABOVE) && is_known.iter().all(|&is_known| is_known);
    if is_exact || overflow == Overflow::Wraps && is_known.iter().all(|&is_known| is_known) {
        unfilter::unfilter(kind, bpp, &mut row, &above.bytes);
        return Row { bytes: row, is_exact };
    }
    for at in 0..row.len() {
        let left = at.checked_sub(bpp).map_or(0, |at| row[at]);
        let corner = at.checked_sub(bpp).map_or(0, |at| above.bytes[at]);
        let kind = if is_known[at] { kind } else { PAETH };
        let expected = unfilter::predicted(kind, left, above.bytes[at], corner);
        let change = filtered[at] as i8;
        row[at] = match overflow {
            Overflow::Stops(layout) if at.is_multiple_of(layout.sample_bytes) => expected.saturating_add_signed(change),
            _ => expected.wrapping_add_signed(change),
        };
    }
    if let Overflow::Stops(layout) = overflow {
        settle(&mut row, &above.bytes, layout);
    }
    Row { bytes: row, is_exact }
}

/// Which way comes nearer to the truth, tried on the rows in front of the damage as if some of them were missing.
fn better_overflow(filtered: &[u8], rows: &[u8], stride: usize, layout: Layout) -> Overflow {
    const MISSING: usize = 12;
    const MOST_ROWS: usize = 256;
    let stops = Overflow::Stops(layout);
    let in_front = rows.len() / stride;
    let first = in_front / 3;
    let Some(known) = first.checked_sub(MISSING) else {
        return stops;
    };
    let all_known = vec![true; stride];
    let error = |overflow| -> u64 {
        let mut above = Row {
            bytes: rows[known * stride..][..stride].to_vec(),
            is_exact: false,
        };
        let mut sum = 0;
        for number in (first..in_front).take(MOST_ROWS) {
            let line = &filtered[number * (stride + 1)..][..=stride];
            above = unfiltered(line[0], layout.pixel_bytes, &line[1..], &all_known, &above, overflow);
            let truth = &rows[number * stride..][..stride];
            let pairs = above.bytes.iter().zip(truth).step_by(layout.sample_bytes);
            sum += pairs.map(|(a, b)| u64::from(a.abs_diff(*b))).sum::<u64>();
        }
        sum
    };
    if error(Overflow::Wraps) < error(stops) {
        Overflow::Wraps
    } else {
        stops
    }
}

/// What is in front of the damage.
struct FrontRows {
    filtered: Vec<u8>,
    /// Without their filters, all of them exact.
    rows: Vec<u8>,
    last: Row,
    /// Where the stream can be read again, a little in front of the place where something was wrong at the latest.
    fault: Start,
}

/// How a picture is stored.
#[derive(Clone, Copy)]
struct Form {
    height: usize,
    stride: usize,
    /// At least 1.
    pixel_bytes: usize,
}

fn front_rows(inflate: &mut Inflate<'_>, form: Form) -> FrontRows {
    let row_len = form.stride + 1;
    let mut output = Front {
        bytes: Vec::new(),
        most: form.height * row_len,
        marks: Vec::new(),
    };
    let first = Start {
        bit: ZLIB_HEADER_LEN * 8,
        block: None,
    };
    let end = inflate.run(first.clone(), false, &mut output);
    let mut filtered = output.bytes;
    let mut rows = Vec::with_capacity(filtered.len());
    let mut last = Row {
        bytes: vec![0; form.stride],
        is_exact: true,
    };
    for line in filtered.chunks_exact(row_len).take(form.height) {
        let mut row = line[1..].to_vec();
        if !unfilter::unfilter(line[0], form.pixel_bytes, &mut row, &last.bytes) {
            break;
        }
        last.bytes = row;
        rows.extend_from_slice(&last.bytes);
    }
    let broken_at = rows.len() / form.stride * row_len;
    let fault = match end {
        End::Fault(fault) if filtered.len() < broken_at + row_len => fault,
        _ => {
            let mark = output.marks.iter().rev().find(|(at, _)| *at <= broken_at);
            mark.map_or(first, |(_, start)| start.clone())
        }
    };
    // what was decoded of the broken row and behind it may already be wrong
    filtered.truncate(broken_at);
    FrontRows {
        filtered,
        rows,
        last,
        fault,
    }
}

/// What can be read behind the rows of `front`, or `None` when that is nothing.
pub(crate) fn resumed(bytes: &[u8], front: &RawPng) -> Option<Resumed> {
    if front.interlaced || front.rows_recovered >= front.height {
        return None;
    }
    let walk = walk(bytes, true).ok()?;
    let form = Form {
        height: front.height as usize,
        stride: front.row_bytes(),
        pixel_bytes: front.bits_per_pixel().div_ceil(8),
    };
    let row_len = form.stride + 1;
    let expected = form.height * row_len;
    let work = (expected as u64 + walk.zdata.len() as u64 * 8).saturating_mul(MOST_WORK);
    let mut search = Search {
        inflate: Inflate::new(&walk.zdata, work),
        expected: expected as u64,
        row_len,
    };
    let known = front_rows(&mut search.inflate, form);
    let in_front = known.rows.len() / form.stride;
    let tail = search.tail(known.fault)?;

    let begin = expected as i64 - tail.bytes as i64;
    let mut back = Back::new(&known.filtered, expected);
    back.restart(begin, 0);
    search.inflate.run(tail.start.clone(), false, &mut back);
    let is_row = |row: &usize| {
        let at = row * row_len;
        at as i64 >= begin && (!back.is_known[at] || back.bytes[at] <= PAETH)
    };
    let behind = (in_front..form.height).rev().take_while(is_row).last()?;
    // what lies in front of these rows is at the wrong place, so nothing may be copied from it
    back.restart(begin, behind * row_len);
    search.inflate.run(tail.start, false, &mut back);

    // indices of a palette and samples that share a byte mean nothing without the row above
    let has_near_values = front.color != RawColor::Indexed && front.bit_depth >= 8;
    let overflow = if has_near_values {
        let layout = Layout {
            pixel_bytes: form.pixel_bytes,
            sample_bytes: usize::from(front.bit_depth) / 8,
            colors: if front.color.samples() < 3 { 1 } else { 3 },
        };
        better_overflow(&known.filtered, &known.rows, form.stride, layout)
    } else {
        Overflow::Wraps
    };
    let mut rows = known.rows;
    rows.resize(behind * form.stride, 0);
    let mut is_there = vec![false; form.height];
    is_there[..in_front].fill(true);
    let mut above = Row {
        is_exact: false,
        ..known.last
    };
    for (row, is_there) in is_there.iter_mut().enumerate().skip(behind) {
        let at = row * row_len;
        let kind = if back.is_known[at] { back.bytes[at] } else { PAETH };
        let range = at + 1..at + row_len;
        let (line, is_known) = (&back.bytes[range.clone()], &back.is_known[range]);
        above = unfiltered(kind, form.pixel_bytes, line, is_known, &above, overflow);
        rows.extend_from_slice(&above.bytes);
        *is_there = above.is_exact || has_near_values;
    }
    Some(Resumed {
        picture: RawPng {
            rows,
            rows_recovered: front.height,
            chunks: front.chunks.clone(),
            chunks_behind: front.chunks_behind.clone(),
            stopped_by: None,
            ..*front
        },
        is_there,
    })
}
