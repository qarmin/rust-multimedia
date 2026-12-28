//! Finds chunks that are missing in the middle of AVI by the index at its end, which lists all of them.

use alloc::vec::Vec;
use core::ops::Range;

#[cfg(feature = "mpegts")]
use super::walk::Length;
use super::{
    index::{Entry, entries_of},
    walk::Found,
};
#[cfg(feature = "repair")]
use super::{
    layout::{Layout, MovieChunk},
    walk::name_of,
};
use crate::{
    containers::{pieces::Piece, riff::ChunkId},
    control::Cancel,
    error::Result,
    input::Input,
    media::{Codec, PcmEncoding},
};
#[cfg(feature = "mpegts")]
use crate::{control::LongList, input::ToldTime};

/// Something that a stream had in front of one of the chunks that are left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Lost {
    /// The number of this chunk, or that of all chunks for what the end had.
    pub(super) before: usize,
    pub(super) bytes: u64,
    /// The rest of the chunk in front of it, of which only the start is there.
    pub(super) is_rest: bool,
}

/// The entries of one stream next to the bodies of its chunks.
struct Comparison<'a> {
    entries: Vec<Entry>,
    chunks: &'a [Range<u64>],
    /// Entries at the end may never have had a chunk, so the last chunks must fit to a single place.
    is_cut: bool,
}

impl Comparison<'_> {
    fn entry_at(&self, place: i64) -> Option<usize> {
        let place = u64::try_from(place).ok()?;
        self.entries.binary_search_by_key(&place, |entry| entry.place).ok()
    }

    /// How much further the chunks at one end of the file are than the index says.
    fn shift(&self, entries: impl Iterator<Item = Entry>, chunks: impl Iterator<Item = Range<u64>>) -> Option<i64> {
        const LOOKED_AT: usize = 16;
        let chunks: Vec<_> = chunks.take(LOOKED_AT).collect();
        let first = chunks.first()?.start.cast_signed();
        let mut best = (0, None);
        for entry in entries.take(LOOKED_AT) {
            let shift = first - entry.place.cast_signed();
            let fits = |chunk: &&Range<u64>| {
                let entry = self.entry_at(chunk.start.cast_signed() - shift);
                let entry = entry.and_then(|index| self.entries.get(index));
                entry.is_some_and(|entry| entry.size == chunk.end - chunk.start)
            };
            let count = chunks.iter().filter(fits).count();
            if count > best.0 {
                best = (count, Some(shift));
            }
        }
        best.1
    }

    /// The same for the end of a file that is cut off. `None` when several places are as good.
    fn only_shift_at_end(&self, cancel: &Cancel) -> Result<Option<i64>> {
        const LOOKED_AT: usize = 16;
        // The last chunk is not whole.
        let chunks: Vec<_> = self.chunks.iter().rev().skip(1).take(LOOKED_AT).collect();
        let Some(first) = chunks.first() else {
            return Ok(None);
        };
        let mut best = (0, None);
        for (step, entry) in self.entries.iter().enumerate() {
            cancel.check_step(step)?;
            if entry.size != first.end - first.start {
                continue;
            }
            let shift = first.start.cast_signed() - entry.place.cast_signed();
            let fits = |chunk: &&&Range<u64>| {
                let entry = self.entry_at(chunk.start.cast_signed() - shift);
                let entry = entry.and_then(|index| self.entries.get(index));
                entry.is_some_and(|entry| entry.size == chunk.end - chunk.start)
            };
            let count = chunks.iter().filter(fits).count();
            if count > best.0 {
                best = (count, Some(shift));
            } else if count == best.0 {
                best.1 = None;
            }
        }
        Ok(best.1)
    }

    /// The entry of every chunk, `None` for those between two gaps.
    fn matches(&self, cancel: &Cancel) -> Result<Option<Vec<Option<usize>>>> {
        let shifts = (
            self.shift(self.entries.iter().copied(), self.chunks.iter().cloned()),
            if self.is_cut {
                self.only_shift_at_end(cancel)?
            } else {
                self.shift(self.entries.iter().rev().copied(), self.chunks.iter().rev().cloned())
            },
        );
        let (Some(front), Some(back)) = shifts else {
            return Ok(None);
        };
        let mut found = Vec::with_capacity(self.chunks.len());
        for (step, chunk) in self.chunks.iter().enumerate() {
            cancel.check_step(step)?;
            let Some(entry) = self.entry_at(chunk.start.cast_signed() - front) else {
                break;
            };
            found.push(Some(entry));
        }
        let (known, last) = (found.len(), found.last().copied().flatten());
        found.resize(self.chunks.len(), None);
        for (step, (chunk, found)) in self.chunks.iter().zip(&mut found).enumerate().skip(known).rev() {
            cancel.check_step(step)?;
            let entry = self.entry_at(chunk.start.cast_signed() - back);
            let Some(entry) = entry.filter(|entry| last.is_none_or(|last| *entry > last)) else {
                break;
            };
            *found = Some(entry);
        }
        Ok(Some(found))
    }
}

/// `chunks` are the bodies of all chunks named `id` that are not empty and lie in front of the index.
pub(super) fn find_lost(
    entries: &[Entry],
    id: ChunkId,
    (chunks, is_cut): (&[Range<u64>], bool),
    cancel: &Cancel,
) -> Result<Vec<Lost>> {
    let of_stream = entries.iter().filter(|entry| entry.id == id && entry.size > 0);
    let comparison = Comparison {
        entries: of_stream.copied().collect(),
        chunks,
        is_cut,
    };
    let Some(matches) = comparison.matches(cancel)? else {
        return Ok(Vec::new());
    };
    let mut lost = Vec::new();
    let mut next = 0;
    // Of chunks without an entry, which take the place of some that seem to be lost.
    let mut unknown = 0_u64;
    let mut add = |range: Range<usize>, before: usize, unknown: &mut u64| {
        for entry in comparison.entries.get(range).unwrap_or_default() {
            if let Some(left) = unknown.checked_sub(entry.size) {
                *unknown = left;
                continue;
            }
            lost.push(Lost {
                before,
                bytes: entry.size,
                is_rest: false,
            });
        }
        *unknown = 0;
    };
    let mut rests = Vec::new();
    for (index, (chunk, entry)) in chunks.iter().zip(&matches).enumerate() {
        cancel.check_step(index)?;
        let bytes = chunk.end - chunk.start;
        let Some(entry) = *entry else {
            unknown += bytes;
            continue;
        };
        add(next..entry, index, &mut unknown);
        next = entry + 1;
        let told = comparison.entries.get(entry).map_or(0, |entry| entry.size);
        if told > bytes {
            rests.push(Lost {
                before: index + 1,
                bytes: told - bytes,
                is_rest: true,
            });
        }
    }
    add(next..comparison.entries.len(), chunks.len(), &mut unknown);
    lost.extend(rests);
    lost.sort_by_key(|lost| (lost.before, !lost.is_rest));
    Ok(lost)
}

#[cfg(feature = "repair")]
impl Layout {
    /// Puts chunks that the index lists and the file has lost in their place, for the first stream of sound. They only have a length, and `can_replace` tells whether something of this length can be written instead.
    pub(crate) fn insert_lost(
        &mut self,
        input: &mut Input<'_>,
        mut can_replace: impl FnMut(&mut Input<'_>, u64) -> Result<bool>,
    ) -> Result<()> {
        let Some((number, ..)) = self.sound_stream() else {
            return Ok(());
        };
        let name = name_of(number);
        let (entries, end) = entries_of(input, (self.index, &self.part_indexes), name)?;
        if entries.is_empty() {
            return Ok(());
        }
        let is_own = |chunk: &MovieChunk| chunk.id == name && chunk.size > 0 && chunk.start < end;
        let own = self.chunks.iter().filter(|chunk| is_own(chunk));
        let places: Vec<_> = own.map(|chunk| chunk.start..chunk.start + chunk.size).collect();
        let cancel = input.control().cancel.clone();
        let mut lost = find_lost(&entries, name, (&places, self.is_cut && end == u64::MAX), &cancel)?;
        lost.retain(|lost| !lost.is_rest && lost.before < places.len());
        if lost.iter().map(|lost| lost.bytes).sum::<u64>() > input.size() {
            return Ok(());
        }
        let mut lost = lost.into_iter().peekable();
        let mut chunks = Vec::with_capacity(self.chunks.len());
        let mut count = 0;
        for (step, chunk) in self.chunks.iter().enumerate() {
            cancel.check_step(step)?;
            if is_own(chunk) {
                while let Some(lost) = lost.next_if(|lost| lost.before <= count) {
                    if can_replace(input, lost.bytes)? {
                        chunks.push(MovieChunk {
                            size: lost.bytes,
                            is_lost: true,
                            ..*chunk
                        });
                    }
                }
                count += 1;
            }
            chunks.push(*chunk);
        }
        self.chunks = chunks;
        Ok(())
    }
}

impl Found {
    /// Has to be called when the whole file was read. A file without damage keeps everything as it is, whatever its index says.
    pub(super) fn compare_with_index(&mut self, input: &mut Input<'_>) -> Result<()> {
        if self.problems.is_empty() {
            return Ok(());
        }
        let cancel = input.control().cancel.clone();
        let most = input.size();
        let part_indexes = core::mem::take(&mut self.part_indexes);
        let indexes = (self.index, part_indexes.as_slice());
        let mut others = core::mem::take(&mut self.others);
        for found in core::iter::once(&mut *self).chain(&mut others) {
            if let Some((name, _)) = found.sound {
                let (entries, end) = entries_of(input, indexes, name)?;
                found.find_lost(name, &entries, (end, most), &cancel)?;
            }
        }
        self.others = others;
        Ok(())
    }

    fn find_lost(&mut self, name: ChunkId, entries: &[Entry], (end, most): (u64, u64), cancel: &Cancel) -> Result<()> {
        let ends = self.pieces.iter().skip(1).map(|next| next.in_stream).chain([self.size]);
        let places = self.pieces.iter().zip(ends);
        // Later parts of a long file have indexes of their own.
        let places = places.filter(|(piece, _)| piece.in_file < end);
        let chunks: Vec<_> = places
            .map(|(piece, end)| piece.in_file..piece.in_file + (end - piece.in_stream))
            .collect();
        let mut lost = find_lost(entries, name, (&chunks, self.is_cut && end == u64::MAX), cancel)?;
        if end == u64::MAX {
            // Indexes of parts stand in front of what they list, so they also know what a cut off file never had.
            lost.retain(|lost| lost.before < chunks.len());
        }
        if lost.iter().map(|lost| lost.bytes).sum::<u64>() <= most {
            self.lost = lost;
            self.is_compared = !entries.is_empty();
        }
        Ok(())
    }

    /// Puts silence into the gaps of a stream whose bytes can be silent.
    pub(super) fn fill_gaps(&mut self) {
        let mut lost = self.lost.iter().peekable();
        if lost.peek().is_none() {
            return;
        }
        let mut pieces: Vec<Piece> = Vec::with_capacity(self.pieces.len() + self.lost.len());
        let mut added = 0;
        let mut fill = |index: usize, start: u64, pieces: &mut Vec<Piece>| {
            let mut bytes = 0;
            while let Some(lost) = lost.next_if(|lost| lost.before <= index) {
                bytes += lost.bytes;
            }
            if bytes > 0 {
                let place = pieces.last().map_or(0, |last| last.place_of(start + added));
                pieces.push(Piece::silence(start + added, place));
                added += bytes;
            }
            added
        };
        for (index, piece) in self.pieces.iter().enumerate() {
            let added = fill(index, piece.in_stream, &mut pieces);
            pieces.push(Piece {
                in_stream: piece.in_stream + added,
                ..*piece
            });
        }
        self.size += fill(usize::MAX, self.size, &mut pieces);
        self.pieces = pieces.into();
    }

    /// What the header of the stream says about the time of its chunks, when some are missing. When it counts bytes, that is the time of every place, which other damage needs as well.
    #[cfg(feature = "mpegts")]
    pub(super) fn told_times(&self) -> LongList<ToldTime> {
        const TIME_RATE: f64 = ToldTime::TIME_RATE as f64;
        const TIME_MASK: u64 = (1 << 33) - 1;
        let mut lost = self.lost.iter().peekable();
        let is_useful = |length: &Length| lost.peek().is_some() || self.is_compared && length.bytes_per_second() > 0;
        let Some(length) = self.length.filter(is_useful) else {
            return LongList::default();
        };
        let (mut lost_chunks, mut lost_bytes) = (0, 0);
        let times = self.pieces.iter().enumerate().map(|(index, piece)| {
            let mut is_behind_loss = false;
            while let Some(lost) = lost.next_if(|lost| lost.before <= index) {
                is_behind_loss = true;
                lost_bytes += lost.bytes;
                lost_chunks += u64::from(!lost.is_rest);
            }
            let seconds = length.seconds_until(index as u64 + lost_chunks, piece.in_stream + lost_bytes);
            ToldTime {
                place: piece.in_stream,
                time: (seconds * TIME_RATE + 0.5) as u64 & TIME_MASK,
                is_behind_loss,
                bytes_per_second: length.bytes_per_second(),
            }
        });
        times.collect::<Vec<_>>().into()
    }

    /// Leaves out chunks of zeros in front of the first frame, which some programs write in the place of silence. Returns the seconds that they take.
    pub(super) fn skip_silence(&mut self, input: &mut Input<'_>, block_bytes: u32) -> Result<f64> {
        let Some(length) = self.length else {
            return Ok(0.0);
        };
        let ends = self.pieces.iter().skip(1).map(|next| next.in_stream).chain([self.size]);
        let (mut count, mut bytes, mut blocks) = (0, 0, 0);
        for (piece, end) in self.pieces.iter().zip(ends) {
            let place = piece.in_file;
            if !input.is_zeros(place..place + (end - piece.in_stream))? {
                break;
            }
            // Each chunk holds as many frames as it has begun blocks.
            blocks += (end - piece.in_stream).div_ceil(block_bytes.into());
            count += 1;
            bytes = end;
        }
        if count == 0 || count == self.pieces.len() {
            return Ok(0.0);
        }
        self.pieces.drain(..count);
        for piece in self.pieces.iter_mut() {
            piece.in_stream -= bytes;
        }
        self.size -= bytes;
        self.lost.retain(|lost| lost.before > count);
        for lost in &mut self.lost {
            lost.before -= count;
        }
        Ok(length.seconds_until(blocks, bytes))
    }

    /// Chunks that are lost in front of each of the others.
    #[cfg(feature = "aac")]
    pub(super) fn lost_in_front_of(&self, index: usize) -> u64 {
        let from = self.lost.partition_point(|lost| lost.before < index);
        let lost = self.lost.get(from..).unwrap_or_default();
        let lost = lost.iter().take_while(|lost| lost.before == index);
        lost.filter(|lost| !lost.is_rest).count() as u64
    }
}

/// The byte of which silence consists, `None` for codecs that have none.
pub(crate) const fn silent_byte(codec: Codec) -> Option<u8> {
    const MIDDLE: u8 = 0x80;
    const ALAW: u8 = 0xd5;
    const MULAW: u8 = 0xff;
    match codec {
        Codec::Pcm(layout) => Some(match layout.encoding {
            PcmEncoding::Signed | PcmEncoding::Float => 0,
            PcmEncoding::Unsigned => MIDDLE,
            PcmEncoding::ALaw => ALAW,
            PcmEncoding::MuLaw => MULAW,
        }),
        Codec::Adpcm(_) => Some(0),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::containers::avi::index::HEADER_BYTES;

    const NAME: ChunkId = *b"00wb";

    /// Entries of 20 chunks with pictures between them.
    fn entries() -> Vec<Entry> {
        let mut place = 4;
        let mut entries = Vec::new();
        for index in 0..40 {
            let (id, size) = if index % 2 == 0 {
                (NAME, 100 + index % 6)
            } else {
                (*b"01dc", 50)
            };
            entries.push(Entry { id, place, size });
            place += size + HEADER_BYTES;
        }
        entries
    }

    fn chunks(entries: &[Entry], shift: i64) -> Vec<Range<u64>> {
        let own = entries.iter().filter(|entry| entry.id == NAME);
        own.map(|entry| {
            let start = entry.place.saturating_add_signed(shift);
            start..start + entry.size
        })
        .collect()
    }

    fn found(chunks: &[Range<u64>]) -> Vec<Lost> {
        find_lost(&entries(), NAME, (chunks, false), &Cancel::default()).unwrap()
    }

    #[test]
    fn chunks_that_moved_tell_of_lost_ones() {
        let entries = entries();
        assert_eq!(found(&chunks(&entries, 2000)), []);
        // The rest moves to the front by what is missing.
        let left = [chunks(&entries[..10], 2000), chunks(&entries[14..], 1700)].concat();
        let lost = |entry: usize| Lost {
            before: 5,
            bytes: entries[entry].size,
            is_rest: false,
        };
        assert_eq!(found(&left), [lost(10), lost(12)]);
        let mut cut = left;
        cut[4].end -= 30;
        let rest = Lost {
            bytes: 30,
            is_rest: true,
            ..lost(10)
        };
        assert_eq!(found(&cut), [rest, lost(10), lost(12)]);
    }

    #[test]
    fn chunks_between_two_gaps_stay() {
        let entries = entries();
        let left = [
            chunks(&entries[..10], 2000),
            chunks(&entries[12..16], 1950),
            chunks(&entries[20..], 1900),
        ]
        .concat();
        let lost = found(&left);
        let bytes: u64 = lost.iter().map(|lost| lost.bytes).sum();
        assert!(lost.iter().all(|lost| lost.before == 7), "{lost:?}");
        let there: u64 = left.iter().map(|chunk| chunk.end - chunk.start).sum();
        let all: u64 = chunks(&entries, 0).iter().map(|chunk| chunk.end - chunk.start).sum();
        assert!(all.abs_diff(there + bytes) <= 105, "{lost:?}");
    }

    #[test]
    fn a_lost_end_is_told() {
        let entries = entries();
        let lost = found(&chunks(&entries[..36], 12));
        assert_eq!(lost.iter().map(|lost| lost.before).collect::<Vec<_>>(), [18, 18]);
    }
}
