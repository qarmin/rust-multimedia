//! Chunks of Wave64 with tags: the summary list, which is like the list INFO of WAV, and the notes of recorders.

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
        broadcast::{NotesKind, RecorderNotes},
        data::Parts,
        info::InfoList,
        store::{TagStore, apply},
    },
};

type Name = [u8; 16];

/// Name and size, which counts the header.
const HEADER_BYTES: u64 = 24;
const NAME_BYTES: u64 = size_of::<Name>() as u64;
/// The header of the file and the name `wave`.
const FILE_HEADER_BYTES: u64 = HEADER_BYTES + NAME_BYTES;
/// Chunks begin at multiples of this.
const ALIGNMENT: u64 = 8;
const SUMMARY_LIST: Name = *b"\xbc\x94\x5f\x92\x5a\x52\xd2\x11\x86\xdc\x00\xc0\x4f\x8e\xdb\x8a";
/// End of the names of chunks that WAV has, too; before it come the four letters.
const NAME_TAIL: [u8; 12] = *b"\xf3\xac\xd3\x11\x8c\xd1\x00\xc0\x4f\x8e\xdb\x8a";
const MAX_CHUNKS: usize = 1 << 16;
/// A file has one chunk of each kind.
const MAX_PARTS: usize = 16;

enum Kind {
    Summary(InfoList),
    Notes(RecorderNotes),
}

struct Part {
    name: Name,
    /// With the header and the padding.
    place: Range<u64>,
    kind: Kind,
}

pub(super) struct Wave64File {
    start: u64,
    /// Behind the last chunk, `None` when the file has no plain end.
    end: Option<u64>,
    /// Bytes of padding that the last chunk lacks.
    missing_padding: u64,
    parts: Vec<Part>,
}

/// Name and size with the header.
fn read_header(input: &mut Input<'_>, offset: u64) -> Result<Option<(Name, u64)>> {
    let header = input.up_to(offset, HEADER_BYTES as usize)?;
    Ok(header
        .split_first_chunk()
        .and_then(|(&name, size)| Some((name, u64::from_le_bytes(*size.first_chunk()?)))))
}

fn letters_of(name: Name) -> Option<[u8; 4]> {
    let (letters, tail) = name.split_first_chunk()?;
    (tail == NAME_TAIL).then_some(*letters)
}

fn name_of(letters: [u8; 4]) -> Name {
    let mut name = [0; size_of::<Name>()];
    for (to, from) in name.iter_mut().zip(letters.into_iter().chain(NAME_TAIL)) {
        *to = from;
    }
    name
}

impl Wave64File {
    pub(super) fn open(input: &mut Input<'_>, start: u64, problems: &mut Problems) -> Result<Self> {
        let size = input.size();
        // What follows the told size is no chunk. A file that was not finished does not tell it.
        let told = read_header(input, start)?.map_or(0, |(_, told)| start.saturating_add(told));
        let limit = if (start + FILE_HEADER_BYTES..=size).contains(&told) {
            told
        } else {
            size
        };
        let mut parts = Vec::new();
        let mut offset = start + FILE_HEADER_BYTES;
        let mut missing_padding = 0;
        for _ in 0..MAX_CHUNKS {
            if limit.saturating_sub(offset) < HEADER_BYTES {
                break;
            }
            let Some((name, len)) = read_header(input, offset)? else {
                break;
            };
            let end = offset.saturating_add(len);
            if len < HEADER_BYTES || end > size {
                break;
            }
            let padded = end.saturating_add((end - start).wrapping_neg() % ALIGNMENT);
            missing_padding = padded.saturating_sub(size);
            let place = offset..padded.min(size);
            if parts.len() < MAX_PARTS
                && let Some(kind) = read_part(input, name, &(offset + HEADER_BYTES..end), problems)?
            {
                parts.push(Part { name, place, kind });
            }
            offset = padded.min(size);
        }
        Ok(Self {
            start,
            end: (offset <= size && limit.saturating_sub(offset) < HEADER_BYTES).then_some(offset),
            missing_padding,
            parts,
        })
    }

    pub(super) fn stores(&self) -> Vec<&dyn TagStore> {
        let (mut stores, mut notes): (Vec<&dyn TagStore>, Vec<&dyn TagStore>) = (Vec::new(), Vec::new());
        for part in &self.parts {
            match &part.kind {
                Kind::Summary(list) => stores.push(list),
                Kind::Notes(content) => notes.push(content),
            }
        }
        stores.extend(notes);
        stores
    }

    pub(super) fn edit(self, edit: &TagEdit, cancel: &Cancel) -> Result<Vec<Splice>> {
        let Some(end) = self.end else {
            return Err(Error::unsupported(
                "writing tags into Wave64 that does not tell where its sound ends",
            ));
        };
        let mut parts = self.parts;
        if edit.adds_recorder_notes {
            for letters in NotesKind::IDS {
                let name = name_of(letters);
                if let Some(kind) = NotesKind::of(letters, Endian::Little)
                    && !parts.iter().any(|part| part.name == name)
                {
                    parts.push(Part {
                        name,
                        place: end..end,
                        kind: Kind::Notes(RecorderNotes::empty(kind)),
                    });
                }
            }
        }
        if !parts.iter().any(|part| matches!(part.kind, Kind::Summary(_))) {
            parts.push(Part {
                name: SUMMARY_LIST,
                place: end..end,
                kind: Kind::Summary(InfoList::new_summary()),
            });
        }

        let mut missing_padding = self.missing_padding;
        let mut new_end = i128::from(end);
        let mut splices = Vec::new();
        for Part { name, place, kind } in parts {
            let body = match kind {
                Kind::Summary(mut list) => {
                    apply(&mut list, edit, cancel)?;
                    list.render()
                }
                Kind::Notes(mut content) => {
                    let old = content.body.clone();
                    apply(&mut content, edit, cancel)?;
                    if content.body.bytes() == old.bytes() {
                        continue;
                    }
                    content.body.into()
                }
            };
            let is_new = place.is_empty();
            // What takes the place of the last chunk has all the padding it needs, and so has the one in front of it.
            if !is_new && place.end == end {
                missing_padding = 0;
            }
            let mut data = Parts::default();
            if body.len() > 0 {
                if is_new {
                    data.push_zeros(std::mem::take(&mut missing_padding) as usize);
                }
                let len = HEADER_BYTES + body.len() as u64;
                data.push(&name);
                data.push(&len.to_le_bytes());
                data.append(&body);
                data.push_zeros((len.wrapping_neg() % ALIGNMENT) as usize);
            }
            new_end += data.len() as i128 - i128::from(place.end - place.start);
            splices.push(Splice::new(place, data));
        }
        let new_size = u64::try_from(new_end - i128::from(self.start)).unwrap_or(0);
        let field = self.start + NAME_BYTES;
        let place = field..field + size_of::<u64>() as u64;
        splices.push(Splice::new(place, new_size.to_le_bytes().to_vec().into()));
        Ok(splices)
    }
}

fn read_part(input: &mut Input<'_>, name: Name, body: &Range<u64>, problems: &mut Problems) -> Result<Option<Kind>> {
    if name == SUMMARY_LIST {
        let read =
            read_tag(input, body, "the summary list").and_then(|data| InfoList::parse_summary(&data, body.start));
        return Ok(keep(read, problems)?.map(Kind::Summary));
    }
    let Some(kind) = letters_of(name).and_then(|letters| NotesKind::of(letters, Endian::Little)) else {
        return Ok(None);
    };
    let read = read_tag(input, body, "the notes of a recorder");
    Ok(keep(read, problems)?.map(|body| Kind::Notes(RecorderNotes { kind, body })))
}
