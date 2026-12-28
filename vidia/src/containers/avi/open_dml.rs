//! Writes the indexes of `OpenDML`, which reach behind the first RIFF list of a file.

use super::{
    chunk::FourCc,
    index::{NOT_KEY, TYPE_OF_CHUNKS, stream_of},
    writer::write_chunk,
};

/// How many numbers of 32 bits an entry has.
const LONGS_OF_CHUNK: u8 = 2;
const LONGS_OF_INDEX: u8 = 4;
/// Entries tell where the data of a chunk begins.
const CHUNK_HEADER: u32 = 8;

/// A chunk in a `movi` list.
#[derive(Debug, Clone, Copy)]
pub(super) struct IndexEntry {
    pub(super) id: FourCc,
    pub(super) key: bool,
    /// From the name of the list.
    pub(super) offset: u32,
    pub(super) size: u32,
}

impl IndexEntry {
    pub(super) fn is_of(&self, stream: u8) -> bool {
        stream_of(self.id) == Some(stream.into())
    }
}

/// The index of the chunks of a stream in one list, whose name lies at `list_name` in the file. `None` when it has none
/// there.
pub(super) fn index_of_list(entries: &[IndexEntry], stream: u8, list_name: u64) -> Option<Vec<u8>> {
    let own: Vec<&IndexEntry> = entries.iter().filter(|entry| entry.is_of(stream)).collect();
    let first = own.first()?;
    let mut index = vec![LONGS_OF_CHUNK, 0, 0, TYPE_OF_CHUNKS];
    index.extend((own.len() as u32).to_le_bytes());
    index.extend(first.id);
    index.extend(list_name.to_le_bytes());
    index.extend([0; 4]);
    for entry in &own {
        let flag = if entry.key { 0 } else { NOT_KEY };
        index.extend((entry.offset + CHUNK_HEADER).to_le_bytes());
        index.extend((entry.size | flag).to_le_bytes());
    }
    let mut chunk = Vec::with_capacity(index.len() + CHUNK_HEADER as usize);
    let [high, low, ..] = first.id;
    write_chunk(&mut chunk, [b'i', b'x', high, low], &index);
    Some(chunk)
}

/// Where the index of a stream in one list is.
#[derive(Debug, Clone, Copy)]
pub(super) struct Place {
    pub(super) offset: u64,
    /// With the header.
    pub(super) size: u32,
    /// Of the stream in this list.
    pub(super) ticks: u32,
}

/// What `indx` in the header of a stream holds. Its size only depends on the number of places.
pub(super) fn index_of_indexes(id: FourCc, places: &[Place]) -> Vec<u8> {
    let mut index = vec![LONGS_OF_INDEX, 0, 0, 0];
    index.extend((places.len() as u32).to_le_bytes());
    index.extend(id);
    index.extend([0; 12]);
    for place in places {
        index.extend(place.offset.to_le_bytes());
        index.extend(place.size.to_le_bytes());
        index.extend(place.ticks.to_le_bytes());
    }
    index
}
