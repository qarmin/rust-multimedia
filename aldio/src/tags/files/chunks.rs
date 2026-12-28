//! Chunks of WAV and AIFF: the list INFO, notes of recorders, texts of AIFF and ID3v2.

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
        aiff::{AiffTexts, Text, is_text},
        broadcast::{NotesKind, RecorderNotes},
        data::Parts,
        id3v2::Id3v2,
        info::{FORM, InfoList},
        store::{TagStore, apply},
    },
};

const HEADER_BYTES: u64 = 8;
const FORM_BYTES: u64 = 4;
const LIST: [u8; 4] = *b"LIST";
/// In WAV; programs also write the name that AIFF uses.
const WAV_ID3: [u8; 4] = *b"id3 ";
const ID3: [u8; 4] = *b"ID3 ";
const TAG_CHUNKS: [&[u8]; 3] = [&LIST, &WAV_ID3, &ID3];
/// Unused room.
const JUNK: [u8; 4] = *b"JUNK";
/// Sizes of RF64 for which the headers of the chunks are too short.
const LONG_SIZES: [u8; 4] = *b"ds64";
const SOUND: [u8; 4] = *b"data";
const LONG_SIZE_BYTES: u64 = 8;
const MAX_CHUNKS: usize = 1 << 16;
/// A file has one chunk of each kind.
const MAX_NOTES: usize = 8;

enum Kind {
    Info(InfoList),
    Id3(Id3v2),
}

/// What the chunk `ds64` tells.
#[derive(Clone, Copy)]
struct LongSizes {
    /// Place of the size of the whole file, which is followed by that of the sound.
    place: u64,
    sound: u64,
}

impl LongSizes {
    fn read(input: &mut Input<'_>, body: &Range<u64>) -> Result<Option<Self>> {
        let place = body.start + LONG_SIZE_BYTES;
        if body.end < place + LONG_SIZE_BYTES {
            return Ok(None);
        }
        let sound = input.up_to(place, LONG_SIZE_BYTES as usize)?.first_chunk();
        Ok(sound.map(|&sound| Self {
            place: body.start,
            sound: u64::from_le_bytes(sound),
        }))
    }
}

struct Part {
    id: [u8; 4],
    /// With the header and the padding.
    place: Range<u64>,
    kind: Kind,
}

/// What a recorder wrote, and the place of its chunk with header and padding.
struct Notes {
    id: [u8; 4],
    place: Range<u64>,
    content: RecorderNotes,
}

pub(super) struct ChunkFile {
    start: u64,
    magic: [u8; 4],
    endian: Endian,
    /// Behind the last chunk, `None` when the file has no plain end.
    end: Option<u64>,
    /// The last chunk has an odd length and nothing behind it.
    lacks_padding: bool,
    long_sizes: Option<LongSizes>,
    parts: Vec<Part>,
    texts: AiffTexts,
    notes: Vec<Notes>,
}

impl ChunkFile {
    pub(super) fn open(input: &mut Input<'_>, start: u64, problems: &mut Problems) -> Result<Self> {
        let header = input.exactly(start, (HEADER_BYTES + FORM_BYTES) as usize, "the header of the file")?;
        let magic = *header.first_chunk().unwrap_or(b"RIFF");
        let endian = match &magic {
            b"RIFX" | b"FORM" => Endian::Big,
            _ => Endian::Little,
        };
        let told_bytes = header.last_chunk::<8>().and_then(|fields| fields.first_chunk::<4>());
        let told_bytes = told_bytes.map_or(0, |&bytes| match endian {
            Endian::Little => u32::from_le_bytes(bytes),
            Endian::Big => u32::from_be_bytes(bytes),
        });
        let told_end = start + HEADER_BYTES + u64::from(told_bytes);
        let size = input.size();
        let mut parts = Vec::new();
        let mut texts = AiffTexts::default();
        let mut notes = Vec::new();
        let mut long_sizes = None;
        let mut offset = start + HEADER_BYTES + FORM_BYTES;
        let mut end = Some(offset);
        let mut lacks_padding = false;
        for _ in 0..MAX_CHUNKS {
            let header = input.up_to(offset, HEADER_BYTES as usize)?;
            let Some((&id, len)) = header.split_first_chunk::<4>() else {
                break;
            };
            let Some(&len) = len.first_chunk() else { break };
            let len = match endian {
                Endian::Little => u32::from_le_bytes(len),
                Endian::Big => u32::from_be_bytes(len),
            };
            let len = match long_sizes {
                // Without a size the file was never finished, and nothing tells where the sound ends.
                Some(LongSizes { sound: 0, .. }) if len == u32::MAX && id == SOUND => u64::MAX,
                Some(LongSizes { sound, .. }) if len == u32::MAX && id == SOUND => sound,
                _ => u64::from(len),
            };
            let start_of_body = offset + HEADER_BYTES;
            let body = start_of_body..start_of_body.saturating_add(len);
            if body.end > size {
                // What stands behind the end that the file tells may be anything.
                if offset != told_end && offset != told_end + told_end % 2 {
                    end = None;
                }
                break;
            }
            // Some programs leave out the byte of padding.
            let is_padded = len % 2 == 1 && !TAG_CHUNKS.contains(&input.up_to(body.end, size_of_val(&id))?);
            lacks_padding = is_padded && body.end == size;
            let padded = (body.end + u64::from(is_padded)).min(size);
            if id == LONG_SIZES && matches!(&magic, b"RF64" | b"BW64") {
                long_sizes = LongSizes::read(input, &body)?;
            }
            if magic == *b"FORM" && is_text(id) {
                let read = read_tag(input, &body, "a text of AIFF");
                texts.items.extend(keep(read, problems)?.map(|body| Text {
                    id,
                    place: Some(offset..padded),
                    body,
                }));
            }
            if magic != *b"FORM"
                && notes.len() < MAX_NOTES
                && let Some(kind) = NotesKind::of(id, endian)
            {
                let read = read_tag(input, &body, "the notes of a recorder");
                notes.extend(keep(read, problems)?.map(|body| Notes {
                    id,
                    place: offset..padded,
                    content: RecorderNotes { kind, body },
                }));
            }
            if let Some(kind) = read_part(input, id, &body, endian, problems)? {
                parts.push(Part {
                    id,
                    place: offset..padded,
                    kind,
                });
            }
            offset = padded;
            end = Some(offset);
        }
        Ok(Self {
            start,
            magic,
            endian,
            end,
            lacks_padding,
            long_sizes,
            parts,
            texts,
            notes,
        })
    }

    /// ID3 first, because it holds more.
    pub(super) fn stores(&self) -> Vec<&dyn TagStore> {
        let mut stores: Vec<&dyn TagStore> = Vec::new();
        for part in &self.parts {
            match &part.kind {
                Kind::Id3(tag) => stores.insert(0, tag),
                Kind::Info(tag) => stores.push(tag),
            }
        }
        if !self.texts.items.is_empty() {
            stores.push(&self.texts);
        }
        stores.extend(self.notes.iter().map(|notes| &notes.content as &dyn TagStore));
        stores
    }

    pub(super) fn edit(mut self, edit: &TagEdit, cancel: &Cancel) -> Result<Vec<Splice>> {
        let is_aiff = self.magic == *b"FORM";
        let is_long = matches!(&self.magic, b"RF64" | b"BW64");
        if is_long && self.long_sizes.is_none() {
            return Err(Error::damaged("the chunk with the long sizes is missing", self.start));
        }
        let Some(end) = self.end else {
            return Err(Error::damaged("a chunk reaches beyond the end of the file", self.start));
        };
        if !self.parts.iter().any(|part| matches!(part.kind, Kind::Id3(_))) {
            self.parts.push(Part {
                id: if is_aiff { ID3 } else { WAV_ID3 },
                place: end..end,
                kind: Kind::Id3(Id3v2::default()),
            });
        }
        // A tag at the end is written anew with all the padding it needs, or goes away.
        let is_last = |part: &Part| part.place.start < end && part.place.end == end;
        self.lacks_padding &= !self.parts.iter().any(is_last);
        let mut splices = Vec::new();
        let mut new_end = i128::from(end);
        self.edit_texts(edit, end, &mut splices, cancel)?;
        let new_notes = if edit.adds_recorder_notes && !is_aiff {
            self.new_notes(edit, cancel)?
        } else {
            Vec::new()
        };
        self.edit_notes(edit, end, &mut splices, cancel)?;
        self.add_notes(new_notes, end, &mut splices);
        for Splice { place, data } in &splices {
            new_end += i128::from(data.len()) - i128::from(place.end - place.start);
        }
        for Part { id, place, kind } in std::mem::take(&mut self.parts) {
            let room = place.end - place.start;
            let body = match kind {
                Kind::Info(mut tag) => {
                    apply(&mut tag, edit, cancel)?;
                    tag.render()
                }
                Kind::Id3(mut tag) => {
                    apply(&mut tag, edit, cancel)?;
                    tag.render(room.saturating_sub(HEADER_BYTES) as usize)?
                }
            };
            let mut data = Parts::default();
            if body.len() > 0 {
                if place.start == end && self.lacks_padding {
                    data.push(&[0]);
                }
                // Only an ID3 tag of odd length at the end of the file has no byte of padding.
                self.endian_chunk(&mut data, id, &body);
            }
            // A shorter list leaves room, which only WAV has a chunk for.
            if let Some(left) = room.checked_sub(data.len() as u64)
                && left >= HEADER_BYTES
                && left % 2 == 0
                && !is_aiff
                && data.len() > 0
            {
                let mut zeros = Parts::default();
                zeros.push_zeros((left - HEADER_BYTES) as usize);
                self.endian_chunk(&mut data, JUNK, &zeros);
            }
            new_end += data.len() as i128 - i128::from(room);
            splices.push(Splice::new(place, data));
        }
        let new_size = new_end - i128::from(self.start + HEADER_BYTES);
        if let Some(LongSizes { place, .. }) = self.long_sizes {
            let size = u64::try_from(new_size).unwrap_or(0);
            let place = place..place + LONG_SIZE_BYTES;
            splices.push(Splice::new(place, size.to_le_bytes().to_vec().into()));
            return Ok(splices);
        }
        let size = u32::try_from(new_size).map_err(|_| Error::unsupported("a file of more than 4 GiB"))?;
        let field = self.start + FORM_BYTES;
        let place = field..field + size_of::<u32>() as u64;
        splices.push(Splice::new(place, self.endian_bytes(size).to_vec().into()));
        Ok(splices)
    }

    /// Writes the notes of recorders that a change names.
    fn edit_notes(&mut self, edit: &TagEdit, end: u64, splices: &mut Vec<Splice>, cancel: &Cancel) -> Result<()> {
        for Notes { id, place, mut content } in std::mem::take(&mut self.notes) {
            let old = content.body.clone();
            apply(&mut content, edit, cancel)?;
            if content.body.bytes() == old.bytes() {
                continue;
            }
            // What takes its place has all the padding it needs.
            self.lacks_padding &= place.end != end;
            let mut data = Parts::default();
            self.endian_chunk(&mut data, id, &content.body.into());
            splices.push(Splice::new(place, data));
        }
        Ok(())
    }

    /// Notes of recorders for fields that belong to a chunk which the file does not have.
    fn new_notes(&self, edit: &TagEdit, cancel: &Cancel) -> Result<Vec<([u8; 4], RecorderNotes)>> {
        let mut new = Vec::new();
        for id in NotesKind::IDS {
            if self.notes.iter().any(|notes| notes.id == id) {
                continue;
            }
            let Some(kind) = NotesKind::of(id, self.endian) else {
                continue;
            };
            let mut content = RecorderNotes::empty(kind);
            let empty = content.body.clone();
            apply(&mut content, edit, cancel)?;
            if content.body.bytes() != empty.bytes() {
                new.push((id, content));
            }
        }
        Ok(new)
    }

    fn add_notes(&mut self, new: Vec<([u8; 4], RecorderNotes)>, end: u64, splices: &mut Vec<Splice>) {
        for (id, content) in new {
            let mut data = Parts::default();
            if std::mem::take(&mut self.lacks_padding) {
                data.push(&[0]);
            }
            self.endian_chunk(&mut data, id, &content.body.into());
            splices.push(Splice::new(end..end, data));
        }
    }

    /// Changes the texts of a file that has some. A new one takes the place of one that is gone, or goes to the end.
    fn edit_texts(&mut self, edit: &TagEdit, end: u64, splices: &mut Vec<Splice>, cancel: &Cancel) -> Result<()> {
        let mut texts = std::mem::take(&mut self.texts);
        if texts.items.is_empty() {
            return Ok(());
        }
        let old: Vec<_> = texts.items.iter().filter_map(|item| item.place.clone()).collect();
        apply(&mut texts, edit, cancel)?;
        let (kept, new): (Vec<_>, Vec<_>) = texts.items.into_iter().partition(|item| item.place.is_some());
        let mut kept = kept.into_iter().filter_map(|item| item.place).peekable();
        let mut new = new.into_iter();
        let chunk = |file: &Self, item: Text| {
            let mut data = Parts::default();
            file.endian_chunk(&mut data, item.id, &item.body.into());
            data
        };
        for place in old {
            if kept.next_if_eq(&place).is_some() {
                continue;
            }
            // What takes its place has all the padding it needs.
            self.lacks_padding &= place.end != end;
            let data = new.next().map(|item| chunk(self, item)).unwrap_or_default();
            splices.push(Splice::new(place, data));
        }
        for item in new {
            let mut data = Parts::default();
            if std::mem::take(&mut self.lacks_padding) {
                data.push(&[0]);
            }
            data.append(&chunk(self, item));
            splices.push(Splice::new(end..end, data));
        }
        Ok(())
    }

    const fn endian_bytes(&self, number: u32) -> [u8; 4] {
        match self.endian {
            Endian::Little => number.to_le_bytes(),
            Endian::Big => number.to_be_bytes(),
        }
    }

    fn endian_chunk(&self, data: &mut Parts, id: [u8; 4], body: &Parts) {
        data.push(&id);
        data.push(&self.endian_bytes(body.len() as u32));
        data.append(body);
        if !body.len().is_multiple_of(2) {
            data.push(&[0]);
        }
    }
}

fn read_part(
    input: &mut Input<'_>,
    id: [u8; 4],
    body: &Range<u64>,
    endian: Endian,
    problems: &mut Problems,
) -> Result<Option<Kind>> {
    match id {
        LIST if input.up_to(body.start, FORM.len())? == FORM => {
            let place = body.start + FORM_BYTES..body.end;
            let read =
                read_tag(input, &place, "the list INFO").and_then(|data| InfoList::parse(&data, place.start, endian));
            Ok(keep(read, problems)?.map(Kind::Info))
        }
        WAV_ID3 | ID3 => {
            let read = read_tag(input, body, "an ID3v2 tag")
                .and_then(|data| Id3v2::parse(&data, body.start, problems, &input.control().cancel));
            Ok(keep(read, problems)?.map(Kind::Id3))
        }
        _ => Ok(None),
    }
}
