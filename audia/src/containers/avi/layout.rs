//! What a file of AVI consists of, for those who write it anew: its descriptions, all chunks with sound and pictures, also behind damage, and which of them the player can begin with.

use alloc::vec::Vec;
use core::ops::Range;

use super::{
    CHUNKS,
    keys::read_keys,
    speed::add_speed,
    walk::{
        DESCRIPTIONS, FILE, GROUP, INDEX, LIST, MOVIE, NAME_BYTES, SEARCH_BYTES, SOUND, STREAM, STREAM_FORMAT,
        STREAM_HEADER, add_part_index, is_misnamed_movie, is_of_stream, is_part_index, name_of, next_chunk,
    },
};
use crate::{
    containers::riff::{Chunk, ChunkId, UNKNOWN_SIZE, is_plausible_id},
    error::{Error, Result},
    input::Input,
};

const FREE: ChunkId = *b"JUNK";
const MAIN_HEADER: ChunkId = *b"avih";
/// Leads to indexes between the chunks, whose places change.
const SUPER_INDEX: ChunkId = *b"indx";
pub(super) const HEADER_BYTES: usize = 8;
const MOST_DESCRIPTION_BYTES: u64 = 1 << 24;
const FIRST_SEARCH_BYTES: usize = 1 << 8;
const MOST_WRONG_PLACES: usize = 1000;
/// Of the number of frames in the main header, and of the length of a stream and the bytes of its units in that of a stream.
const FRAMES: usize = 16;
pub(super) const UNITS: usize = 32;
pub(super) const UNIT_BYTES: usize = 44;

/// A chunk with sound, pictures or text.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MovieChunk {
    pub(super) id: ChunkId,
    /// Of the body.
    pub(super) start: u64,
    pub(super) size: u64,
    pub(super) is_key: bool,
    /// Gone, but listed in the index.
    pub(super) is_lost: bool,
}

impl MovieChunk {
    pub(super) fn stream(self) -> usize {
        let [tens, ones, ..] = self.id;
        usize::from(tens.wrapping_sub(b'0')) * 10 + usize::from(ones.wrapping_sub(b'0'))
    }

    pub(super) const fn has_pictures(self) -> bool {
        matches!(self.id, [_, _, b'd', b'b' | b'c'])
    }

    /// Of its body.
    pub(crate) const fn place(self) -> Range<u64> {
        self.start..self.start + self.size
    }

    /// Bytes of a chunk in whose place something else has to be written.
    pub(crate) fn lost_bytes(self) -> Option<u64> {
        self.is_lost.then_some(self.size)
    }

    pub(crate) const fn has_sound(self) -> bool {
        matches!(self.id, [_, _, b'w', b'b'])
    }

    pub(super) const fn holds_sound(self) -> bool {
        self.has_sound() && self.size > 0
    }
}

/// The chunks of a file, with those of all parts of a long one.
#[derive(Debug, Default)]
pub(crate) struct Layout {
    /// The list with all descriptions, with its header.
    pub(crate) descriptions: Vec<u8>,
    /// Whole chunks in front of and behind the sound and the pictures.
    pub(crate) front: Vec<Range<u64>>,
    pub(crate) behind: Vec<Range<u64>>,
    pub(crate) chunks: Vec<MovieChunk>,
    /// Places where something had to be left out.
    pub(crate) damage: Vec<u64>,
    /// Whether the size of the file is that in its header.
    pub(crate) has_right_size: bool,
    pub(super) index: Option<Chunk>,
    pub(super) part_indexes: Vec<Chunk>,
    /// The last chunk is not whole.
    pub(super) is_cut: bool,
    /// Where something else begins, such as a tag.
    pub(crate) end: u64,
}

/// The kind of the later parts of a long file (`OpenDML`).
const LATER_PART: ChunkId = *b"AVIX";

/// What may stand between the chunks of streams.
fn is_harmless(id: ChunkId) -> bool {
    id == LIST || id == FREE || id == INDEX || is_part_index(id) || is_of_stream(id)
}

/// Where the next chunk begins, given where the padding of this one ends.
fn place_behind(chunk: Chunk) -> u64 {
    chunk.end().saturating_add(chunk.size % CHUNKS.alignment())
}

/// The next chunk of a stream, or the index, that something known follows.
fn find_any(input: &mut Input<'_>, mut offset: u64) -> Result<Option<u64>> {
    // Mostly the next one is near.
    let (mut wrong_places, mut window) = (0, FIRST_SEARCH_BYTES);
    loop {
        let data = input.up_to(offset, window)?;
        let len = data.len();
        let ids = data.windows(size_of::<ChunkId>()).zip(offset..);
        let places: Vec<u64> = ids
            .filter(|(id, _)| id.first_chunk().is_some_and(|&id| is_of_stream(id) || id == INDEX))
            .map(|(_, place)| place)
            .collect();
        for place in places {
            if let Some(chunk) = CHUNKS.read(input, place)?
                && chunk.end() <= input.size()
                && (chunk.id == INDEX || next_chunk(input, chunk)?.is_none_or(|next| is_harmless(next.id)))
            {
                return Ok(Some(place));
            }
            wrong_places += 1;
            if wrong_places > MOST_WRONG_PLACES {
                return Ok(None);
            }
        }
        if len < window {
            return Ok(None);
        }
        offset += (len - size_of::<ChunkId>() + 1) as u64;
        window = (2 * window).min(SEARCH_BYTES);
    }
}

/// The list with the chunks of all streams, for files whose chunks in front of it lead nowhere.
fn find_movie(input: &mut Input<'_>, mut offset: u64) -> Result<Option<u64>> {
    const NAME_PLACE: usize = 8;
    const BYTES: usize = NAME_PLACE + size_of::<ChunkId>();
    loop {
        let data = input.up_to(offset, SEARCH_BYTES)?;
        let found = data
            .windows(BYTES)
            .position(|bytes| bytes.starts_with(&LIST) && bytes.ends_with(&MOVIE));
        if let Some(place) = found {
            return Ok(Some(offset + place as u64));
        }
        if data.len() < SEARCH_BYTES {
            return Ok(None);
        }
        offset += (data.len() - BYTES + 1) as u64;
    }
}

impl Layout {
    pub(crate) fn read(input: &mut Input<'_>, start: u64) -> Result<Self> {
        let size = input.size();
        let file = CHUNKS.read(input, start)?.filter(|file| file.id == FILE);
        let file = file.ok_or_else(|| Error::damaged("the start of AVI is broken", start))?;
        let mut layout = Self {
            has_right_size: file.size > NAME_BYTES && file.end() <= size,
            end: size,
            ..Self::default()
        };
        let mut keys = None;
        let mut offset = file.start + NAME_BYTES;
        let mut has_movie = false;
        let mut descriptions_start: Option<u64> = None;
        while offset < size {
            if layout.has_right_size && offset >= file.end() {
                let end = layout.read_parts(input, place_behind(file))?;
                layout.end = end.unwrap_or(file.end());
                break;
            }
            let chunk = CHUNKS.read(input, offset)?.filter(|chunk| is_plausible_id(chunk.id));
            let Some(chunk) = chunk.filter(|chunk| chunk.id == LIST || chunk.end() <= size) else {
                let movie = match descriptions_start {
                    Some(start) if !has_movie => find_movie(input, start)?.map(|movie| (start, movie)),
                    _ => None,
                };
                let Some((start, movie)) = movie else {
                    layout.damage.push(offset);
                    if !has_movie
                        && descriptions_start.is_some()
                        && let Some(end) = layout.read_nameless_movie(input, offset)?
                    {
                        has_movie = true;
                        offset = end;
                        continue;
                    }
                    break;
                };
                // Where bytes are missing in the descriptions, their size reaches into the sound.
                layout.descriptions.truncate((movie - start) as usize);
                layout.damage.push(offset.min(movie));
                layout.front.retain(|part| part.end <= movie);
                offset = movie;
                continue;
            };
            let name = input.up_to(chunk.start, NAME_BYTES as usize)?.first_chunk().copied();
            match (chunk.id, name) {
                (FILE, Some(LATER_PART)) if has_movie => {
                    layout.end = layout.read_parts(input, offset)?.unwrap_or(offset);
                    break;
                }
                // A menu of DivX or another file, which begins too early because bytes are missing in this one.
                (FILE, _) if has_movie => {
                    layout.has_right_size = false;
                    layout.end = offset;
                    break;
                }
                (FILE, _) => return Err(Error::unsupported("AVI of several parts").at_offset(offset)),
                (LIST, Some(MOVIE)) if !has_movie => {
                    has_movie = true;
                    offset = layout.read_movie(input, chunk)?;
                    continue;
                }
                (LIST, Some(DESCRIPTIONS)) if layout.descriptions.is_empty() => {
                    let len = chunk.end().saturating_sub(offset);
                    if len > MOST_DESCRIPTION_BYTES {
                        return Err(Error::unsupported("AVI with such long descriptions").at_offset(offset));
                    }
                    layout.descriptions = input.take(offset, len as usize, "the descriptions of AVI")?;
                    descriptions_start = Some(offset);
                }
                (INDEX, _) => {
                    keys = Some((read_keys(input, chunk, &layout)?, offset));
                    layout.index = Some(chunk);
                }
                _ if !has_movie && is_misnamed_movie(input, chunk, name)? => {
                    has_movie = true;
                    layout.damage.push(offset);
                    offset = layout.read_movie(input, chunk)?;
                    continue;
                }
                _ if chunk.end() > size => {
                    layout.damage.push(offset);
                    break;
                }
                _ if has_movie => layout.behind.push(offset..chunk.end()),
                _ => layout.front.push(offset..chunk.end()),
            }
            offset = place_behind(chunk);
        }
        if layout.descriptions.is_empty() || !has_movie {
            return Err(Error::damaged("the descriptions of AVI are missing", start));
        }
        layout.mark_keys(input, keys.as_ref().map(|(keys, end)| (&**keys, *end)))?;
        Ok(layout)
    }

    /// The chunks of all later parts of a long file. Returns where the last one ends, `None` when no part begins there.
    fn read_parts(&mut self, input: &mut Input<'_>, mut offset: u64) -> Result<Option<u64>> {
        let mut end = None;
        while let Some(part) = CHUNKS.read(input, offset)?.filter(|part| part.id == FILE)
            && input.up_to(part.start, NAME_BYTES as usize)? == LATER_PART
        {
            offset = self.read_part(input, part)?;
            end = Some(offset);
        }
        Ok(end)
    }

    /// Returns where the next part begins.
    fn read_part(&mut self, input: &mut Input<'_>, part: Chunk) -> Result<u64> {
        let size = input.size();
        let is_whole = part.size > NAME_BYTES && part.end() <= size;
        self.has_right_size &= is_whole;
        let end = if is_whole { place_behind(part).min(size) } else { size };
        let mut offset = part.start + NAME_BYTES;
        while offset < end {
            let Some(chunk) = CHUNKS.read(input, offset)?.filter(|chunk| is_plausible_id(chunk.id)) else {
                self.damage.push(offset);
                let Some(next) = self.read_nameless_movie(input, offset)? else {
                    return Ok(end);
                };
                offset = next;
                continue;
            };
            let name = input.up_to(chunk.start, NAME_BYTES as usize)?.first_chunk().copied();
            if chunk.id == FILE {
                return Ok(offset);
            }
            let is_misnamed = is_misnamed_movie(input, chunk, name)?;
            if is_misnamed {
                self.damage.push(offset);
            }
            if is_misnamed || (chunk.id, name) == (LIST, Some(MOVIE)) {
                offset = self.read_movie(input, chunk)?;
            } else if chunk.end() > size {
                self.damage.push(offset);
                return Ok(size);
            } else {
                offset = place_behind(chunk);
            }
        }
        Ok(offset.min(size))
    }

    /// The chunks of a list whose header is gone. Returns where they end.
    fn read_nameless_movie(&mut self, input: &mut Input<'_>, offset: u64) -> Result<Option<u64>> {
        let Some(place) = find_any(input, offset)? else {
            return Ok(None);
        };
        let list = Chunk {
            id: LIST,
            start: place.saturating_sub(NAME_BYTES),
            size: UNKNOWN_SIZE,
        };
        self.read_movie(input, list).map(Some)
    }

    /// Returns where the list ends.
    fn read_movie(&mut self, input: &mut Input<'_>, list: Chunk) -> Result<u64> {
        let size = input.size();
        let is_told = list.size > NAME_BYTES && list.size != UNKNOWN_SIZE && list.end() <= size;
        let told_end = is_told.then(|| place_behind(list));
        self.has_right_size &= is_told;
        let mut offset = list.start + NAME_BYTES;
        while offset < told_end.unwrap_or(size) {
            let chunk = CHUNKS.read(input, offset)?.filter(|chunk| is_harmless(chunk.id));
            if let Some(chunk) = chunk {
                if chunk.id == INDEX {
                    return Ok(offset);
                }
                if chunk.id == LIST && input.up_to(chunk.start, NAME_BYTES as usize)? == GROUP {
                    offset = chunk.start + NAME_BYTES;
                    continue;
                }
                if chunk.end() <= size {
                    let next = next_chunk(input, chunk)?;
                    if next.is_none_or(|next| is_plausible_id(next.id)) {
                        self.add(chunk);
                        offset = next.map_or(size, |next| next.start - HEADER_BYTES as u64);
                        continue;
                    }
                }
            }
            let place = find_any(input, offset + 1)?;
            // Only what lies inside of a chunk says that its size is wrong.
            let whole = chunk.filter(|chunk| chunk.end() <= size && place.is_none_or(|place| place >= chunk.end()));
            if let Some(chunk) = whole {
                self.add(chunk);
                self.damage.push(chunk.end());
            } else {
                self.damage.push(offset);
            }
            let Some(place) = place else {
                if let Some(chunk) = chunk.filter(|_| whole.is_none()) {
                    self.is_cut = true;
                    self.add_start_of(chunk, size);
                }
                return Ok(size);
            };
            offset = place;
        }
        Ok(offset)
    }

    fn add(&mut self, chunk: Chunk) {
        if is_part_index(chunk.id) {
            add_part_index(&mut self.part_indexes, chunk);
        }
        if is_of_stream(chunk.id) {
            self.chunks.push(MovieChunk {
                id: chunk.id,
                start: chunk.start,
                size: chunk.size,
                is_key: false,
                is_lost: false,
            });
        }
    }

    /// What is left of the last chunk, when it is sound of which every unit can be used.
    fn add_start_of(&mut self, chunk: Chunk, size: u64) {
        let Some((number, header, _)) = self.sound_stream() else {
            return;
        };
        let unit_bytes = number_at(header, UNIT_BYTES).unwrap_or(0).into();
        let units = size.saturating_sub(chunk.start).checked_div(unit_bytes).unwrap_or(0);
        if name_of(number) == chunk.id && units > 0 {
            self.add(Chunk {
                size: units * unit_bytes,
                ..chunk
            });
        }
    }

    /// Whether all chunks with sound belong to one stream.
    pub(crate) fn has_one_sound(&self) -> bool {
        let mut sound = self.chunks.iter().filter(|chunk| chunk.has_sound());
        let first = sound.next().map(|chunk| chunk.id);
        sound.all(|chunk| Some(chunk.id) == first)
    }

    /// Whether the header of the first stream of sound tells its length in bytes. Otherwise every chunk counts.
    pub(super) fn counts_bytes(&self) -> bool {
        let header = self.sound_stream().map(|(_, header, _)| header);
        header
            .and_then(|header| number_at(header, UNIT_BYTES))
            .is_some_and(|bytes| bytes > 0)
    }

    pub(crate) fn has_pictures(&self) -> bool {
        self.chunks.iter().any(|chunk| chunk.has_pictures())
    }

    /// Of the bodies of all chunks with sound, without empty ones.
    pub(crate) fn sound_places(&self) -> Vec<Range<u64>> {
        let chunks = self.chunks.iter().filter(|chunk| chunk.holds_sound());
        let chunks = chunks.filter(|chunk| !chunk.is_lost);
        chunks
            .map(|chunk| chunk.start..chunk.start.saturating_add(chunk.size))
            .collect()
    }

    /// The descriptions with lengths that fit the chunks, and without indexes of the other kind.
    pub(crate) fn updated_descriptions(&self) -> Vec<u8> {
        let mut counts = [(0_u64, 0_u64); 100];
        let mut pictures = 0;
        for chunk in &self.chunks {
            if let Some((count, bytes)) = counts.get_mut(chunk.stream()) {
                *count += 1;
                *bytes = bytes.saturating_add(chunk.size);
            }
            pictures += u64::from(chunk.has_pictures());
        }
        let mut data = self.descriptions.clone();
        keep_inside(&mut data);
        let mut counts = counts.into_iter();
        for (id, body) in parts_of(&data, HEADER_BYTES + NAME_BYTES as usize..data.len()) {
            if id == MAIN_HEADER {
                shorten(&mut data, body.start + FRAMES, pictures);
            } else if id == LIST && data.get(body.clone()).is_some_and(|list| list.starts_with(&STREAM)) {
                let (count, bytes) = counts.next().unwrap_or_default();
                add_speed(&mut data, body.clone(), (count, bytes));
                for (id, body) in parts_of(&data, body.start + NAME_BYTES as usize..body.end) {
                    if id == STREAM_HEADER {
                        let unit_bytes = number_at(&data, body.start + UNIT_BYTES).unwrap_or(0);
                        let is_sound = data.get(body.clone()).is_some_and(|header| header.starts_with(&SOUND));
                        // A chunk may hold several packets of sound.
                        let units = if is_sound {
                            bytes.checked_div(unit_bytes.into())
                        } else {
                            Some(count)
                        };
                        if let Some(units) = units {
                            shorten(&mut data, body.start + UNITS, units);
                        }
                    } else if id == SUPER_INDEX
                        && let Some(name) = data.get_mut(body.start - HEADER_BYTES..body.start - HEADER_BYTES / 2)
                    {
                        name.copy_from_slice(&FREE);
                    }
                }
            }
        }
        data
    }

    /// Number, header and format of the first stream of sound.
    pub(crate) fn sound_stream(&self) -> Option<(u16, &[u8], &[u8])> {
        self.sound_stream_from(0)
    }

    /// The first one whose number is not below `least`.
    pub(crate) fn sound_stream_from(&self, least: u16) -> Option<(u16, &[u8], &[u8])> {
        let data = &self.descriptions;
        let mut number = 0;
        for (id, body) in parts_of(data, HEADER_BYTES + NAME_BYTES as usize..data.len()) {
            if id != LIST || !data.get(body.clone())?.starts_with(&STREAM) {
                continue;
            }
            let parts = parts_of(data, body.start + NAME_BYTES as usize..body.end);
            let find = |wanted: ChunkId| {
                let (_, body) = parts.iter().find(|(id, _)| *id == wanted)?;
                data.get(body.clone())
            };
            if number >= least
                && let Some(header) = find(STREAM_HEADER).filter(|header| header.starts_with(&SOUND))
            {
                return Some((number, header, find(STREAM_FORMAT)?));
            }
            number += 1;
        }
        None
    }
}

/// Chunks in memory, with the places of their bodies.
pub(super) fn parts_of(data: &[u8], range: Range<usize>) -> Vec<(ChunkId, Range<usize>)> {
    let mut parts = Vec::new();
    let mut offset = range.start;
    while offset + HEADER_BYTES <= range.end
        && let Some(&id) = data.get(offset..).and_then(<[u8]>::first_chunk)
        && let Some(size) = number_at(data, offset + HEADER_BYTES / 2)
    {
        let start = offset + HEADER_BYTES;
        let end = start.saturating_add(size as usize);
        parts.push((id, start..end.min(range.end).max(start)));
        offset = end.saturating_add(size as usize % 2);
        if offset >= range.end {
            break;
        }
    }
    parts
}

/// Shortens parts that reach beyond the list they are in, and leaves out what follows the last part.
fn keep_inside(data: &mut Vec<u8>) {
    let first = HEADER_BYTES + NAME_BYTES as usize;
    let mut parts = parts_of(data, first..data.len());
    let known = parts.iter().take_while(|(id, _)| is_plausible_id(*id)).count();
    parts.truncate(known);
    data.truncate(parts.last().map_or(first, |(_, body)| body.end.next_multiple_of(2)));
    parts.push((LIST, HEADER_BYTES..data.len()));
    for (id, body) in parts.clone() {
        if id == LIST && data.get(body.clone()).is_some_and(|list| list.starts_with(&STREAM)) {
            parts.extend(parts_of(data, body.start + NAME_BYTES as usize..body.end));
        }
    }
    for (_, body) in parts {
        let field = data.get_mut(body.start - HEADER_BYTES / 2..body.start);
        if let Some(field) = field.and_then(<[u8]>::first_chunk_mut) {
            *field = (body.len() as u32).to_le_bytes();
        }
    }
}

pub(super) fn number_at(data: &[u8], place: usize) -> Option<u32> {
    let bytes = data.get(place..)?.first_chunk()?;
    Some(u32::from_le_bytes(*bytes))
}

/// Writes a number of units, unless the file told a lower one.
fn shorten(data: &mut [u8], place: usize, units: u64) {
    let units = u32::try_from(units).unwrap_or(u32::MAX);
    let is_longer = number_at(data, place).is_some_and(|told| told == 0 || told > units);
    if is_longer && let Some(field) = data.get_mut(place..).and_then(<[u8]>::first_chunk_mut) {
        *field = units.to_le_bytes();
    }
}
