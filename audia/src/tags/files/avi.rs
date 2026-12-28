//! The list INFO of AVI, which stands in front of the sound and pictures or behind them. Nothing in the file may move, because its tables tell places, so a new list goes into the room of the old one, into unused room elsewhere or to the end of the file.

use std::ops::Range;

use super::{super::plan::Splice, outer::keep, read_tag};
use crate::{
    control::Cancel,
    error::{Error, Result},
    input::Input,
    media::Endian,
    problem::Problems,
    tags::{
        TagEdit,
        data::Parts,
        info::{FORM, InfoList},
        store::apply,
    },
};

const HEADER_BYTES: usize = 8;
/// Name and size of the file and the name of its kind.
const FORM_BYTES: u64 = 12;
const LIST: [u8; 4] = *b"LIST";
/// Unused room, as ffmpeg leaves it behind the list and in front of the sound.
const JUNK: [u8; 4] = *b"JUNK";
const MAX_CHUNKS: usize = 1 << 12;
/// More unused room stays what it is.
const MAX_JUNK_BYTES: u64 = 1 << 20;

const fn is_small(junk: &Range<u64>) -> bool {
    junk.end - junk.start <= MAX_JUNK_BYTES
}

/// Name, body and the end with the padding of a chunk that lies in the file.
fn chunk_at(input: &mut Input<'_>, offset: u64) -> Result<Option<([u8; 4], Range<u64>, u64)>> {
    let header = input.up_to(offset, HEADER_BYTES)?;
    let Some((&id, Ok(len))) = header
        .split_first_chunk::<4>()
        .map(|(id, len)| (id, <[u8; 4]>::try_from(len)))
    else {
        return Ok(None);
    };
    let start = offset + HEADER_BYTES as u64;
    let end = start.saturating_add(u32::from_le_bytes(len).into());
    let size = input.size();
    Ok((end <= size).then(|| (id, start..end, end.next_multiple_of(2).min(size))))
}

pub(super) struct AviFile {
    pub(super) list: Option<InfoList>,
    /// The first list with its header, and unused room behind it.
    room: Option<Range<u64>>,
    /// Unused room beside the list.
    free: Option<Range<u64>>,
    whole: Option<Whole>,
}

/// A file of a single part with nothing but unused room behind it, so that something can be put at its end.
#[derive(Clone, Copy)]
struct Whole {
    /// Where the size of the part stands.
    size_place: u64,
    /// Behind the last chunk of the part.
    end: u64,
    file_end: u64,
}

impl Whole {
    fn find(input: &mut Input<'_>, start: u64) -> Result<Option<Self>> {
        const SIZE_BYTES: usize = 4;
        let size_place = start + SIZE_BYTES as u64;
        let Some(&told) = input.up_to(size_place, SIZE_BYTES)?.first_chunk() else {
            return Ok(None);
        };
        let told = u64::from(u32::from_le_bytes(told));
        let file_end = input.size();
        // Some programs count the header as well.
        let bytes = if start + told == file_end {
            told
        } else {
            told + HEADER_BYTES as u64
        };
        let end = start + bytes;
        let is_last = match file_end.checked_sub(end) {
            None => false,
            Some(rest) if rest < HEADER_BYTES as u64 => true,
            // VirtualDub fills its last sector.
            Some(_) => {
                matches!(chunk_at(input, end)?, Some((JUNK, junk, behind)) if behind == file_end && is_small(&junk))
            }
        };
        Ok((is_last && (end - start).is_multiple_of(2)).then_some(Self {
            size_place,
            end,
            file_end,
        }))
    }

    /// Puts a chunk at the end, in place of what is there from `place` on.
    fn replace_end(self, place: u64, data: Parts) -> Result<[Splice; 2]> {
        let bytes = place + data.len() as u64 - (self.size_place + 4);
        let bytes = u32::try_from(bytes).map_err(|_| Error::unsupported("AVI of more than 4 GiB in one part"))?;
        let mut size = Parts::default();
        size.push(&bytes.to_le_bytes());
        Ok([
            Splice::new(self.size_place..self.size_place + 4, size),
            Splice::new(place..self.file_end, data),
        ])
    }
}

impl AviFile {
    /// Reads the first list INFO among the chunks of a file. Damage in front of it is told by those who read the sound.
    pub(super) fn open(input: &mut Input<'_>, start: u64, problems: &mut Problems) -> Result<Self> {
        let mut file = Self {
            list: None,
            room: None,
            free: None,
            whole: Whole::find(input, start)?,
        };
        let mut offset = start + FORM_BYTES;
        for _ in 0..MAX_CHUNKS {
            if file.whole.is_some_and(|whole| offset == whole.end) {
                break;
            }
            let Some((id, body, mut end)) = chunk_at(input, offset)? else {
                break;
            };
            if id == LIST && input.up_to(body.start, FORM.len())? == FORM {
                if file.room.is_some() {
                    // A new list behind this one would not be the first one.
                    (file.free, file.whole) = (None, None);
                    return Ok(file);
                }
                let place = body.start + FORM.len() as u64..body.end;
                let read = read_tag(input, &place, "the list INFO")
                    .and_then(|data| InfoList::parse(&data, place.start, Endian::Little));
                if let Some((JUNK, junk, behind)) = chunk_at(input, end)?
                    && is_small(&junk)
                {
                    end = behind;
                }
                file.list = keep(read, problems)?;
                file.room = Some(offset..end);
            } else if id == JUNK && is_small(&body) {
                file.free.get_or_insert(offset..end);
            }
            offset = end;
        }
        // What stands behind something broken would not be found.
        file.whole = file.whole.filter(|whole| offset == whole.end);
        Ok(file)
    }

    pub(super) fn edit(self, edit: &TagEdit, cancel: &Cancel) -> Result<Vec<Splice>> {
        if self.room.is_some() && self.list.is_none() {
            return Err(Error::unsupported("changing a damaged list of tags in AVI"));
        }
        let mut list = self.list.unwrap_or_else(|| InfoList::new(Endian::Little));
        apply(&mut list, edit, cancel)?;
        if let Some(room) = &self.room
            && let Some(data) = fill(&mut list, room)?
        {
            return Ok(vec![Splice::new(room.clone(), data)]);
        }
        let data = render(&list)?;
        if data.len() == 0 {
            return Ok(Vec::new());
        }
        if let (Some(whole), Some(room)) = (self.whole, &self.room)
            && room.end == whole.end
        {
            return Ok(whole.replace_end(room.start, data)?.into());
        }
        let in_free_room = match self.free {
            Some(free) => fill(&mut list, &free)?.map(|data| Splice::new(free, data)),
            None => None,
        };
        let mut splices = if let Some(splice) = in_free_room {
            vec![splice]
        } else {
            let whole = self
                .whole
                .ok_or_else(|| Error::unsupported("tags in AVI that need more room than there is"))?;
            whole.replace_end(whole.end, data)?.into()
        };
        if let Some(old) = self.room {
            let mut data = Parts::default();
            push_unused(&mut data, room_bytes(&old))?;
            splices.push(Splice::new(old, data));
        }
        Ok(splices)
    }
}

fn room_bytes(room: &Range<u64>) -> usize {
    usize::try_from(room.end - room.start).unwrap_or(usize::MAX)
}

/// The list with unused room behind it, so that both fill a place. `None` when it is too long.
fn fill(list: &mut InfoList, room: &Range<u64>) -> Result<Option<Parts>> {
    let room = room_bytes(room);
    let mut data = render(list)?;
    // What is left has to hold the header of a chunk.
    if let Some(left @ 1..HEADER_BYTES) = room.checked_sub(data.len()) {
        list.lengthen_last(left);
        data = render(list)?;
    }
    match room.checked_sub(data.len()) {
        Some(0) => Ok(Some(data)),
        Some(left @ HEADER_BYTES..) => {
            push_unused(&mut data, left)?;
            Ok(Some(data))
        }
        _ => Ok(None),
    }
}

/// `bytes` with the header, for which there has to be room.
fn push_unused(data: &mut Parts, bytes: usize) -> Result<()> {
    let zeros = bytes.saturating_sub(HEADER_BYTES);
    push_header(data, JUNK, zeros)?;
    data.push_zeros(zeros);
    Ok(())
}

/// The whole chunk, nothing when the list is empty.
fn render(list: &InfoList) -> Result<Parts> {
    let body = list.render();
    let mut data = Parts::default();
    if body.len() > 0 {
        push_header(&mut data, LIST, body.len())?;
        data.append(&body);
    }
    Ok(data)
}

fn push_header(data: &mut Parts, id: [u8; 4], len: usize) -> Result<()> {
    let len = u32::try_from(len).map_err(|_| Error::unsupported("a list of tags of more than 4 GiB"))?;
    data.push(&id);
    data.push(&len.to_le_bytes());
    Ok(())
}
