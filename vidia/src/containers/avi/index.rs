//! `idx1` and the `OpenDML` indexes, which tell the key frames and spare a seek the way through the chunks.

use std::sync::Arc;

use super::chunk::{Chunk, FourCc};

const ENTRY: usize = 16;
const OFFSET_AT: usize = 8;
const SIZE_AT: usize = 12;
const FLAG_KEY: u32 = 0x10;
/// Head of an `OpenDML` index before its entries.
const HEAD: usize = 24;
const TYPE_OF_INDEXES: u8 = 0;
pub(super) const TYPE_OF_CHUNKS: u8 = 1;
pub(super) const NOT_KEY: u32 = 1 << 31;
/// `qwBaseOffset` plus the offset of an entry points at the data, not at the header.
const CHUNK_HEADER: u64 = 8;

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..)?.first_chunk().map(|bytes| u32::from_le_bytes(*bytes))
}

fn u64_at(data: &[u8], at: usize) -> Option<u64> {
    data.get(at..)?.first_chunk().map(|bytes| u64::from_le_bytes(*bytes))
}

/// The third letter tells palettes and other extras from pictures and sound.
pub(super) const fn is_packet(id: FourCc) -> bool {
    !matches!(id, [_, _, b'p' | b'i', _])
}

/// Stream number in a chunk name such as `00dc`.
pub(super) fn stream_of(id: FourCc) -> Option<usize> {
    let [high, low, ..] = id;
    let digit = |byte: u8| char::from(byte).to_digit(10).map(|digit| digit as usize);
    Some(digit(high)? * 10 + digit(low)?)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Entry {
    /// Of the header.
    pub(super) offset: u64,
    /// Without the header.
    pub(super) size: u32,
    pub(super) stream: u8,
    pub(super) is_key: bool,
    /// A picture or sound, not a palette or anything else that takes no time.
    pub(super) is_packet: bool,
}

/// What the indexes say about the chunks, sorted by their place in the file.
#[derive(Debug, Default, Clone)]
pub(super) struct ChunkIndex(Arc<Vec<Entry>>);

impl ChunkIndex {
    pub(super) fn new(mut entries: Vec<Entry>) -> Self {
        entries.sort_by_key(|entry| (entry.offset, !entry.is_key));
        entries.dedup_by_key(|entry| entry.offset);
        Self(Arc::new(entries))
    }

    pub(super) fn is_key(&self, stream: usize, offset: usize) -> bool {
        let found = self.0.binary_search_by_key(&(offset as u64), |entry| entry.offset);
        let entry = found.ok().and_then(|at| self.0.get(at));
        entry.is_some_and(|entry| entry.is_key && usize::from(entry.stream) == stream)
    }

    /// Bytes of all packets of a stream, `None` when there is no index.
    pub(super) fn bytes_of(&self, stream: usize) -> Option<u64> {
        let entries = self.0.iter().filter(|entry| entry.is_packet);
        let sizes = entries.filter(|entry| usize::from(entry.stream) == stream);
        (!self.0.is_empty()).then(|| sizes.map(|entry| u64::from(entry.size)).sum())
    }

    /// Packets of a stream without anything in them, which only say that the picture before them stays.
    pub(super) fn empty_packets_of(&self, stream: usize) -> u64 {
        let empty = self.0.iter().filter(|entry| entry.is_packet && entry.size == 0);
        empty.filter(|entry| usize::from(entry.stream) == stream).count() as u64
    }

    pub(super) fn entries(&self) -> &[Entry] {
        &self.0
    }

    /// Those of chunks that begin at this place or behind it.
    pub(super) fn entries_from(&self, offset: u64) -> &[Entry] {
        let first = self.0.partition_point(|entry| entry.offset < offset);
        self.0.get(first..).unwrap_or_default()
    }
}

/// How many of the first entries have a chunk of their name where they point with this base.
fn leads_to_chunks(data: &[u8], entries: &[[u8; ENTRY]], base: u64) -> usize {
    const LOOKED_AT: usize = 8;
    let entries = entries.iter().take(LOOKED_AT);
    let is_right = |entry: &&[u8; ENTRY]| {
        let place = u32_at(*entry, OFFSET_AT).and_then(|offset| usize::try_from(base + u64::from(offset)).ok());
        let name = place.and_then(|place| data.get(place..)?.first_chunk::<4>());
        name.is_some() && name == entry.first_chunk::<4>()
    };
    entries.filter(is_right).count()
}

/// Collects the entries of all indexes of a file.
#[derive(Debug, Default)]
pub(super) struct IndexReader(pub(super) Vec<Entry>);

impl IndexReader {
    /// Offsets are counted from the `movi` list or from the start of the file, which the first entry tells.
    pub(super) fn read_idx1(&mut self, data: &[u8], index: &Chunk, movi: &Chunk) {
        let (entries, _) = index.payload(data).as_chunks::<ENTRY>();
        let list_name = movi.start as u64 - 4;
        let Some(first) = entries.first().and_then(|entry| u32_at(entry, OFFSET_AT)) else {
            return;
        };
        let is_absolute = u64::from(first) >= list_name;
        let (told, other) = if is_absolute { (0, list_name) } else { (list_name, 0) };
        // the first entry may be damaged
        let base = if leads_to_chunks(data, entries, told) == 0 && leads_to_chunks(data, entries, other) > 1 {
            other
        } else {
            told
        };
        self.read_entries(entries, base);
    }

    /// The same for a list whose place is not known: a row of chunks that was found tells it.
    #[cfg(feature = "repair")]
    pub(super) fn read_idx1_of_row(&mut self, data: &[u8], index: &Chunk, row: &[Chunk]) {
        let entries = index.payload(data).as_chunks::<ENTRY>().0;
        let is_of = |(entry, chunk): (&[u8; ENTRY], &Chunk)| {
            entry.first_chunk() == Some(&chunk.id)
                && u32_at(entry, SIZE_AT).map(|size| size as usize) == Some(chunk.len())
        };
        let mut places = entries.windows(row.len().max(1));
        let first = places
            .find(|entries| entries.iter().zip(row).all(is_of))
            .and_then(|entries| u32_at(entries.first()?, OFFSET_AT));
        let base = first.and_then(|first| (row.first()?.offset as u64).checked_sub(first.into()));
        if let Some(base) = base {
            self.read_entries(entries, base);
        }
    }

    fn read_entries(&mut self, entries: &[[u8; ENTRY]], base: u64) {
        for entry in entries {
            let (Some(id), Some(flags), Some(offset), Some(size)) = (
                entry.first_chunk::<4>(),
                u32_at(entry, 4),
                u32_at(entry, OFFSET_AT),
                u32_at(entry, SIZE_AT),
            ) else {
                return;
            };
            if let Some(stream) = stream_of(*id).and_then(|stream| u8::try_from(stream).ok()) {
                self.0.push(Entry {
                    offset: base + u64::from(offset),
                    size,
                    stream,
                    is_key: flags & FLAG_KEY != 0,
                    is_packet: is_packet(*id),
                });
            }
        }
    }

    /// Reads an `indx` chunk: a list of indexes, or the entries themselves.
    pub(super) fn read_open_dml(&mut self, data: &[u8], payload: &[u8], stream: usize) {
        match payload.get(3) {
            Some(&TYPE_OF_CHUNKS) => self.read_standard(payload, stream),
            Some(&TYPE_OF_INDEXES) => {
                let used = u32_at(payload, 4).unwrap_or(0) as usize;
                let entries = payload.get(HEAD..).unwrap_or_default().as_chunks::<ENTRY>().0;
                for entry in entries.iter().take(used) {
                    let part = u64_at(entry, 0)
                        .and_then(|offset| usize::try_from(offset).ok())
                        .and_then(|offset| Chunk::read(data, offset).ok());
                    if let Some(part) = part {
                        let payload = part.payload(data);
                        if payload.get(3) == Some(&TYPE_OF_CHUNKS) {
                            self.read_standard(payload, stream);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn read_standard(&mut self, payload: &[u8], stream: usize) {
        let Ok(stream) = u8::try_from(stream) else { return };
        let used = u32_at(payload, 4).unwrap_or(0) as usize;
        let base = u64_at(payload, 12).unwrap_or(0);
        for entry in payload
            .get(HEAD..)
            .unwrap_or_default()
            .as_chunks::<8>()
            .0
            .iter()
            .take(used)
        {
            let (Some(offset), Some(size)) = (u32_at(entry, 0), u32_at(entry, 4)) else {
                return;
            };
            let data_at = base.saturating_add(u64::from(offset));
            self.0.push(Entry {
                offset: data_at.saturating_sub(CHUNK_HEADER),
                size: size & !NOT_KEY,
                stream,
                is_key: size & NOT_KEY == 0,
                is_packet: true,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_without_a_picture_are_told_apart() {
        let entries = [(0, 10, true), (0, 0, true), (1, 0, true), (0, 0, false), (0, 0, true)];
        let entries = (0..).zip(entries).map(|(offset, (stream, size, is_packet))| Entry {
            offset,
            size,
            stream,
            is_key: false,
            is_packet,
        });
        let index = ChunkIndex::new(entries.collect());
        assert_eq!((index.empty_packets_of(0), index.empty_packets_of(1)), (2, 1));
    }

    #[test]
    fn idx1_counts_from_the_list_or_from_the_file() {
        let movi = Chunk {
            id: *b"LIST",
            list: Some(*b"movi"),
            offset: 100,
            start: 112,
            end: 500,
        };
        for first in [4_u32, 112] {
            let mut data = Vec::new();
            for (id, flags, offset) in [
                (b"00dc", 0x10_u32, first),
                (b"01wb", 0x10, first + 50),
                (b"00dc", 0, first + 90),
            ] {
                data.extend_from_slice(id);
                for value in [flags, offset, 10] {
                    data.extend_from_slice(&value.to_le_bytes());
                }
            }
            let index = Chunk {
                id: *b"idx1",
                list: None,
                offset: 0,
                start: 0,
                end: data.len(),
            };
            let mut reader = IndexReader::default();
            reader.read_idx1(&data, &index, &movi);
            let index = ChunkIndex::new(reader.0);
            assert_eq!(index.entries().len(), 3, "first offset {first}");
            let keys = [(0, 112), (1, 162), (0, 202)].map(|(stream, offset)| index.is_key(stream, offset));
            assert_eq!(keys, [true, true, false], "first offset {first}");
        }
    }
}
